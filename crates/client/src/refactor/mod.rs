//! Execute reviewed refactor plans over existing local or HTTP library operations.
mod apply;
mod catalog;
mod evidence;
mod provenance;
mod query;
pub use provenance::{MoveProvenance, follow_history, move_provenance};
pub use query::{LinkRelation, LinkSelection, links};
mod step_error;
use crate::{ClientError, ClientResult, Library, retry::RetryPolicy};
pub use apply::{ApplyReport, Outcome, Step, StepKind, apply};
pub(crate) use apply::{apply_checked, move_complete};
use brains_domain::{HexId, Scope};
pub use brains_sdk::planner::{self, Action, Placement, Plan, Request, Snapshot};
use catalog::Catalog;
use std::collections::BTreeMap;

pub fn vault_name(client: &dyn Library) -> ClientResult<String> {
    RetryPolicy::default()
        .run(|| client.capabilities())?
        .vault
        .ok_or_else(|| {
            ClientError::invalid(
                "VAULT_UNAVAILABLE",
                "the instance did not identify its vault",
            )
        })
}
fn scopes(client: &dyn Library) -> ClientResult<Vec<Scope>> {
    RetryPolicy::default()
        .run(|| client.session())?
        .scopes
        .iter()
        .map(|s| Scope::parse(s).map_err(Into::into))
        .collect()
}
pub struct PreparedPlan {
    pub plan: Plan,
    pub lines: Vec<Vec<usize>>,
}

pub fn prepare(
    client: &dyn Library,
    action: Action,
    expected: Option<(&str, &str)>,
) -> ClientResult<PreparedPlan> {
    let scoped = matches!(
        action,
        Action::Move {
            update_links: false,
            ..
        }
    );
    let catalog = Catalog::load(client, scoped)?;
    let request = Request {
        vault: vault_name(client)?,
        operation_id: HexId::generate(),
        action,
    };
    let skeleton = catalog.skeleton()?;
    if let Some((path, id)) = expected {
        let revision = HexId::from_hex(id)?;
        if !skeleton.iter().any(|f| {
            f.path == path && f.revision == revision && f.content != planner::Content::Trashed
        }) {
            return Err(brains_domain::DomainError::RevisionConflict {
                path: path.into(),
                current_revision: skeleton
                    .iter()
                    .find(|f| f.path == path)
                    .map(|f| f.revision.to_string()),
            }
            .into());
        }
    }
    let placement = planner::plan(&request, &skeleton)?;
    let targets: Vec<_> = match &placement {
        Plan::Move { moves, .. } => moves
            .iter()
            .flat_map(|m| [m.source.as_str(), m.target.as_str()])
            .collect(),
        Plan::Redirect { redirect, .. } => vec![redirect.source.as_str()],
    };
    let mentions = match &request.action {
        Action::Move { sources, .. } => sources.iter().map(String::as_str).collect(),
        Action::Redirect { source, .. } => vec![source.as_str()],
    };
    let files = catalog.notes(client, &targets, &mentions)?;
    let plan = planner::plan(&request, &files)?;
    let texts: BTreeMap<_, _> = files
        .iter()
        .filter_map(|f| match &f.content {
            planner::Content::Markdown { text } => Some((f.path.as_str(), text)),
            _ => None,
        })
        .collect();
    let lines = plan
        .review()
        .rewrites
        .iter()
        .map(|r| {
            let (path, _) = plan.input(r)?;
            Ok(r.lines(texts[path]))
        })
        .collect::<ClientResult<_>>()?;
    Ok(PreparedPlan { plan, lines })
}

pub fn live_referrers(client: &dyn Library, path: &str) -> ClientResult<planner::Backlinks> {
    let files = Catalog::load(client, false)?.notes(client, &[path], &[])?;
    Ok(planner::referrers(&files, path)?)
}
fn remaining_backlinks(
    client: &dyn Library,
    moves: &[&planner::FileMove],
    mut reviewed: BTreeMap<String, planner::ReviewedLinks>,
) -> ClientResult<BTreeMap<String, planner::Backlinks>> {
    let paths: Vec<_> = moves
        .iter()
        .flat_map(|m| [m.source.as_str(), m.target.as_str()])
        .collect();
    let files = Catalog::load(client, false)?.notes(client, &paths, &[])?;
    let reader = crate::retry::RetryingEndpoint::new(client, RetryPolicy::default());
    let markdown: std::collections::BTreeSet<_> = files
        .iter()
        .filter(|f| matches!(f.content, planner::Content::Markdown { .. }))
        .map(|f| f.path.as_str())
        .collect();
    for m in moves {
        if markdown.contains(m.target.as_str()) && !reviewed.contains_key(&m.target) {
            use crate::endpoint::FileEndpoint;
            let bytes = reader.revision_bytes(&m.source, m.base_revision.as_str())?;
            let original = std::str::from_utf8(&bytes).unwrap_or_default();
            reviewed.insert(
                m.target.clone(),
                planner::ReviewedLinks::between(original, original)?,
            );
        }
    }
    Ok(planner::remaining_backlinks(&files, moves, &reviewed)?)
}

pub(crate) fn prepare_file_moves(
    client: &dyn Library,
    moves: &[planner::FileMove],
    update_links: bool,
    pending: Vec<Snapshot>,
) -> ClientResult<Plan> {
    let catalog = Catalog::load(client, !update_links)?;
    let changed: Vec<_> = moves
        .iter()
        .flat_map(|m| [m.source.as_str(), m.target.as_str()])
        .collect();
    let sources: Vec<_> = moves.iter().map(|m| m.source.as_str()).collect();
    let mut files = catalog.notes(client, &changed, &sources)?;
    if !pending.is_empty() {
        let replaced: std::collections::BTreeSet<_> =
            pending.iter().map(|f| f.path.as_str()).collect();
        files.retain(|f| !replaced.contains(f.path.as_str()));
        files.extend(pending);
    }
    Ok(planner::plan_file_moves(
        vault_name(client)?,
        HexId::generate(),
        moves,
        &files,
        update_links,
    )?)
}
