use super::{
    evidence::*,
    live_referrers, remaining_backlinks, scopes,
    step_error::{StepError, StepResult, conflict, retry_step},
    vault_name,
};
use crate::{
    ClientError, ClientResult, Library, Precondition, TransferKind,
    endpoint::FileEndpoint,
    retry::{RetryPolicy, RetryingEndpoint},
};
use brains_api_types::TransferBody;
use brains_domain::{HexId, Scope};
use brains_sdk::planner::{FileMove, NextStep, Plan, RedirectSource, Rewrite, RewriteBase};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Move,
    Rewrite,
    Trash,
}
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Applied,
    AlreadyApplied,
    Pending {
        reason: String,
    },
    Failed {
        code: String,
        message: String,
        exit_code: i32,
    },
}
impl Outcome {
    pub fn complete(&self) -> bool {
        matches!(self, Self::Applied | Self::AlreadyApplied)
    }
    fn failed(error: StepError) -> Self {
        let (code, message, exit_code) = match error {
            StepError::Partial(message) => ("PARTIAL_MOVE".into(), message, 7),
            StepError::Conflict { path, reason } => {
                ("REVISION_CONFLICT".into(), format!("{path}: {reason}"), 5)
            }
            StepError::Transport(e) => (
                e.code.clone().unwrap_or_else(|| "REQUEST_FAILED".into()),
                e.to_string(),
                e.exit_code(),
            ),
        };
        Self::Failed {
            code,
            message,
            exit_code,
        }
    }
}
#[derive(Debug, Serialize)]
pub struct Step {
    pub kind: StepKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(flatten)]
    pub outcome: Outcome,
}
#[derive(Debug, Serialize)]
pub struct ApplyReport {
    pub operation_id: String,
    pub steps: Vec<Step>,
    pub remaining_backlinks: BTreeMap<String, brains_sdk::planner::Backlinks>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_error: Option<Outcome>,
}
impl ApplyReport {
    pub fn exit_code(&self) -> i32 {
        if let Some(Outcome::Failed { exit_code, .. }) = &self.verification_error {
            return *exit_code;
        }
        let mut codes = self.steps.iter().filter_map(|s| match s.outcome {
            Outcome::Failed { exit_code, .. } => Some(exit_code),
            _ => None,
        });
        if self.steps.iter().all(|s| s.outcome.complete()) {
            return if self.remaining_backlinks.is_empty() {
                0
            } else {
                7
            };
        }
        if codes.clone().any(|c| c == 6) {
            return 6;
        }
        if self.steps.iter().any(|s| s.outcome.complete()) {
            return 7;
        }
        codes.next().unwrap_or(7)
    }
    fn step(
        &mut self,
        kind: StepKind,
        path: &str,
        target: Option<&str>,
        result: StepResult<Outcome>,
    ) -> bool {
        let outcome = result.unwrap_or_else(Outcome::failed);
        let complete = outcome.complete();
        self.steps.push(Step {
            kind,
            path: path.into(),
            target: target.map(str::to_owned),
            outcome,
        });
        complete
    }
}

pub(crate) fn move_complete(client: &dyn Library, m: &FileMove, op: &HexId) -> ClientResult<bool> {
    let source = head(client, &m.source)?.map(receipt).transpose()?;
    Ok(decision(client, &m.target, |history| {
        m.next(op, source.as_ref(), history)
    })?
    .0 == NextStep::Complete)
}

fn move_file(
    client: &dyn Library,
    m: &FileMove,
    op: &HexId,
    visible: &[Scope],
    before_write: &impl Fn(&FileMove) -> ClientResult<()>,
) -> StepResult<Outcome> {
    let source = head(client, &m.source)?.map(receipt).transpose()?;
    let choose = || {
        decision(client, &m.target, |history| {
            m.next(op, source.as_ref(), history)
        })
    };
    let result = match choose()?.0 {
        NextStep::Complete => return Ok(Outcome::AlreadyApplied),
        NextStep::Conflict { reason } => return Err(conflict(&m.source, &reason)),
        NextStep::CopiedWithConflict { reason } => return Err(StepError::Partial(reason)),
        NextStep::TrashSource { if_revision } => {
            namespace(client, &m.target, visible)?;
            before_write(m)?;
            client
                .delete(&m.source, if_revision.as_str(), Some(op.as_str()))
                .map(|_| ())
        }
        NextStep::Transfer => {
            namespace(client, &m.target, visible)?;
            before_write(m)?;
            match client.transfer(
                TransferKind::Move,
                TransferBody {
                    source: m.source.clone(),
                    target: m.target.clone(),
                    expected_source_revision: m.base_revision.to_string(),
                    operation_id: op.to_string(),
                },
            ) {
                Ok(r) if r.partial || !r.copied || !r.source_trashed => {
                    return Err(StepError::Partial(r.error.map_or_else(
                        || "target copied; source not trashed".into(),
                        |e| e.message,
                    )));
                }
                result => result.map(|_| ()),
            }
        }
        _ => {
            return Err(ClientError::invalid("INVALID_PLAN", "unexpected move decision").into());
        }
    };
    if let Err(e) = result {
        if matches!(e.status, 404 | 409 | 410 | 412) {
            let actual = head(client, &m.source)?.map(receipt).transpose()?;
            match decision(client, &m.target, |history| {
                m.next(op, actual.as_ref(), history)
            })?
            .0
            {
                NextStep::Complete => return Ok(Outcome::AlreadyApplied),
                NextStep::Conflict { reason } => return Err(conflict(&m.source, &reason)),
                NextStep::CopiedWithConflict { reason } => return Err(StepError::Partial(reason)),
                _ => {}
            }
        }
        return Err(e.into());
    }
    Ok(Outcome::Applied)
}

struct Prepared<'a> {
    rewrite: &'a Rewrite,
    result: String,
    dependencies: BTreeSet<&'a str>,
}
fn rewrite_note(client: &dyn Library, plan: &Plan, note: &Prepared<'_>) -> StepResult<Outcome> {
    let r = note.rewrite;
    let op = &plan.review().operation_id;
    let moved = match &r.base {
        RewriteBase::Original { .. } => None,
        RewriteBase::AfterMove { source } => plan.moves().iter().find(|m| m.source == *source),
    };
    let choose = || decision(client, &r.path, |history| r.next(op, moved, history));
    match choose()? {
        (NextStep::Write { if_revision }, Some(content)) => {
            let result = client.put_content(
                &r.path,
                note.result.as_bytes(),
                &content.media_type,
                Some(content.executable),
                Precondition::IfRevision(if_revision.to_string()),
                Some(op.as_str()),
            );
            match result {
                Ok(_) => Ok(Outcome::Applied),
                Err(e) if matches!(e.status, 409 | 412) && choose()?.0 == NextStep::Complete => {
                    Ok(Outcome::AlreadyApplied)
                }
                Err(e) => Err(e.into()),
            }
        }
        (NextStep::Complete, _) => Ok(Outcome::AlreadyApplied),
        (NextStep::Conflict { reason }, _) => Err(conflict(&r.path, &reason)),
        _ => Err(ClientError::invalid("INVALID_PLAN", "unexpected rewrite decision").into()),
    }
}
fn verify_replacement(client: &dyn Library, plan: &Plan, r: &RedirectSource) -> StepResult<()> {
    let Some(head) = head(client, &r.replacement)?.map(receipt).transpose()? else {
        return Err(conflict(&r.replacement, "redirect replacement is missing"));
    };
    let review = plan.review();
    if head.revision == r.replacement_revision
        && head.action != brains_domain::RevisionAction::Trash
    {
        return Ok(());
    }
    if let Some(edit) = review.rewrites.iter().find(|e| e.path == r.replacement)
        && edit.next(&review.operation_id, None, std::slice::from_ref(&head))? == NextStep::Complete
        && head.parent.as_ref() == Some(&r.replacement_revision)
    {
        return Ok(());
    }
    Err(conflict(
        &r.replacement,
        "redirect replacement changed since review",
    ))
}
fn redirect_state(client: &dyn Library, plan: &Plan, r: &RedirectSource) -> StepResult<Outcome> {
    let src = head(client, &r.source)?
        .map(receipt)
        .transpose()?
        .ok_or_else(|| conflict(&r.source, "redirect source is missing"))?;
    if src.is_trash(&r.base_revision, &plan.review().operation_id) {
        return Ok(Outcome::AlreadyApplied);
    }
    if src.revision != r.base_revision || src.action == brains_domain::RevisionAction::Trash {
        return Err(conflict(&r.source, "redirect source changed since review"));
    }
    verify_replacement(client, plan, r)?;
    Ok(Outcome::Pending {
        reason: "awaiting backlink rewrites".into(),
    })
}

/// Apply the reviewed steps using their original operation ID and per-path preconditions.
pub fn apply(client: &dyn Library, plan: &Plan) -> ClientResult<ApplyReport> {
    apply_checked(client, plan, |_| Ok(()))
}

pub(crate) fn apply_checked(
    client: &dyn Library,
    plan: &Plan,
    before_write: impl Fn(&FileMove) -> ClientResult<()>,
) -> ClientResult<ApplyReport> {
    plan.validate(&vault_name(client)?)?;
    let review = plan.review();
    let op = &review.operation_id;
    let retry = RetryPolicy::default();
    let visible = scopes(client)?;
    if !matches!(
        plan,
        Plan::Move {
            update_links: false,
            ..
        }
    ) {
        super::catalog::require_full_read(&visible)?;
    }
    if !plan.moves().is_empty() {
        let endpoint = RetryingEndpoint::new(client, retry);
        for prefix in super::catalog::read_prefixes(visible.clone()) {
            let entries = endpoint.files_under(prefix.as_deref())?;
            brains_sdk::planner::check_move_spellings(
                entries.iter().map(|e| e.path.as_str()),
                plan.moves(),
            )?;
        }
    }
    let mut report = ApplyReport {
        operation_id: op.to_string(),
        steps: Vec::new(),
        remaining_backlinks: BTreeMap::new(),
        verification_error: None,
    };
    if let Plan::Redirect { redirect: r, .. } = plan {
        match retry_step(retry, || redirect_state(client, plan, r)) {
            Ok(Outcome::Pending { .. }) => {}
            other => {
                let done = matches!(other, Ok(Outcome::AlreadyApplied));
                for edit in &review.rewrites {
                    report.step(
                        StepKind::Rewrite,
                        &edit.path,
                        None,
                        Ok(if done {
                            Outcome::AlreadyApplied
                        } else {
                            Outcome::Pending {
                                reason: "redirect precondition failed".into(),
                            }
                        }),
                    );
                }
                report.step(StepKind::Trash, &r.source, None, other);
                return Ok(report);
            }
        }
    }
    let reader = RetryingEndpoint::new(client, retry);
    let mut notes = Vec::new();
    let mut reviewed_links = BTreeMap::new();
    for r in &review.rewrites {
        let (path, revision) = plan.input(r)?;
        let note = match reader.revision_bytes(path, revision.as_str()) {
            Ok(bytes) => {
                let source = std::str::from_utf8(&bytes).map_err(|_| {
                    ClientError::invalid("INVALID_PLAN", "reviewed revision is not UTF-8 Markdown")
                })?;
                let result = r.apply(source)?;
                if matches!(
                    plan,
                    Plan::Move {
                        update_links: true,
                        ..
                    }
                ) {
                    reviewed_links.insert(
                        r.path.clone(),
                        super::planner::ReviewedLinks::between(source, &result)?,
                    );
                }
                Ok(Prepared {
                    rewrite: r,
                    result,
                    dependencies: plan.dependencies(r, source)?,
                })
            }
            Err(error) => Err(StepError::Transport(error)),
        };
        notes.push((r, note));
    }
    let mut completed = BTreeMap::new();
    for m in plan.moves() {
        let done = report.step(
            StepKind::Move,
            &m.source,
            Some(&m.target),
            retry_step(retry, || move_file(client, m, op, &visible, &before_write)),
        );
        completed.insert(m.source.as_str(), done);
    }
    for (rewrite, note) in notes {
        let result = note.and_then(|n| {
            let blocked: Vec<_> = n
                .dependencies
                .iter()
                .filter(|p| completed.get(**p) != Some(&true))
                .copied()
                .collect();
            if !blocked.is_empty() {
                return Ok(Outcome::Pending {
                    reason: format!("waiting for move of {}", blocked.join(", ")),
                });
            }
            retry_step(retry, || rewrite_note(client, plan, &n))
        });
        report.step(StepKind::Rewrite, &rewrite.path, None, result);
    }
    if let Plan::Redirect { redirect: r, .. } = plan {
        let result = if report.steps.iter().all(|s| s.outcome.complete()) {
            (|| {
                let remaining = live_referrers(client, &r.source)?;
                if !remaining.is_empty() {
                    return Err(conflict(
                        &r.source,
                        &format!(
                            "live backlinks remain from {}",
                            remaining.keys().cloned().collect::<Vec<_>>().join(", ")
                        ),
                    ));
                }
                retry_step(retry, || {
                    if matches!(redirect_state(client, plan, r)?, Outcome::AlreadyApplied) {
                        return Ok(Outcome::AlreadyApplied);
                    }
                    client.delete(&r.source, r.base_revision.as_str(), Some(op.as_str()))?;
                    Ok(Outcome::Applied)
                })
            })()
        } else {
            Ok(Outcome::Pending {
                reason: "backlink rewrites are incomplete".into(),
            })
        };
        report.step(StepKind::Trash, &r.source, None, result);
    }
    if let Plan::Move {
        update_links: true,
        moves,
        ..
    } = plan
    {
        let committed: Vec<_> = moves
            .iter()
            .filter(|m| completed.get(m.source.as_str()) == Some(&true))
            .collect();
        if !committed.is_empty() {
            match remaining_backlinks(client, &committed, reviewed_links) {
                Ok(refs) => report.remaining_backlinks = refs,
                Err(e) => report.verification_error = Some(Outcome::failed(e.into())),
            }
        }
    }
    Ok(report)
}
