//! Execute reviewed refactor plans over the existing local or HTTP library operations.
mod apply;
mod evidence;
use crate::{
    ClientError, ClientResult, Library,
    retry::{RetryPolicy, RetryingEndpoint},
};
pub use apply::{ApplyReport, Outcome, Step, StepKind, apply};
use brains_domain::{FileKind, HexId, Scope};
use brains_sdk::planner::Content;
pub use brains_sdk::planner::{self, Action, Placement, Plan, Request, Snapshot};
use std::collections::{BTreeMap, BTreeSet};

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
fn inventory(client: &dyn Library, visible_only: bool) -> ClientResult<Vec<Snapshot>> {
    use crate::endpoint::FileEndpoint;
    let endpoint = RetryingEndpoint::new(client, RetryPolicy::default());
    let mut entries = BTreeMap::new();
    let mut prefixes = vec![None];
    if visible_only {
        let grants = scopes(client)?;
        if !grants.iter().any(|s| s.prefix.is_none()) {
            let mut allowed: BTreeSet<_> = grants.into_iter().filter_map(|s| s.prefix).collect();
            let all = allowed.clone();
            allowed.retain(|p| {
                !all.iter()
                    .any(|a| a != p && brains_domain::path::prefix_has(a, p))
            });
            prefixes = allowed.into_iter().map(Some).collect();
        }
    }
    for prefix in prefixes {
        for e in endpoint.files_under(prefix.as_deref())? {
            entries.insert(e.path.clone(), e);
        }
    }
    entries
        .into_values()
        .map(|entry| {
            let content = if entry.state == "trashed" {
                Content::Trashed
            } else if entry.kind == Some(FileKind::Note)
                || entry.kind.is_none()
                    && matches!(
                        brains_domain::kind::extension_of(&entry.path)
                            .to_ascii_lowercase()
                            .as_str(),
                        "md" | "markdown"
                    )
            {
                let bytes = endpoint.revision_bytes(&entry.path, &entry.revision)?;
                match String::from_utf8(bytes) {
                    Ok(text) => Content::Markdown { text },
                    Err(_) => Content::File,
                }
            } else {
                Content::File
            };
            Ok(Snapshot {
                path: entry.path,
                revision: HexId::from_hex(&entry.revision)?,
                content,
            })
        })
        .collect()
}

pub fn prepare(
    client: &dyn Library,
    action: Action,
    expected: Option<(&str, &str)>,
) -> ClientResult<Plan> {
    let scoped = matches!(
        action,
        Action::Move {
            update_links: false,
            ..
        }
    );
    let inventory = inventory(client, scoped)?;
    if let Some((path, id)) = expected {
        let revision = HexId::from_hex(id)?;
        if !inventory
            .iter()
            .any(|f| f.path == path && f.revision == revision && f.content != Content::Trashed)
        {
            return Err(evidence::conflict(
                path,
                "the source no longer has the supplied revision",
            ));
        }
    }
    Ok(planner::plan(
        &Request {
            vault: vault_name(client)?,
            operation_id: HexId::generate(),
            action,
        },
        &inventory,
    )?)
}

pub fn live_referrers(
    client: &dyn Library,
    path: &str,
) -> ClientResult<BTreeMap<String, BTreeSet<usize>>> {
    Ok(planner::referrers(&inventory(client, false)?, path)?)
}
