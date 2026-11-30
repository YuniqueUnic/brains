//! Plan vault refactorings from pinned file snapshots without reading or changing storage.

mod moves;
mod rewrite;
mod syntax;
#[cfg(target_arch = "wasm32")]
mod wasm;

use std::collections::{BTreeMap, BTreeSet};

use brains_domain::{DomainError, DomainResult, HexId, VaultPath};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PLAN_VERSION: u32 = 1;
pub use rewrite::{Edit, Rewrite, Warning, WarningKind};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub path: String,
    pub revision: HexId,
    pub content: Content,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Content {
    Markdown { text: String },
    File,
    Trashed,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    #[default]
    Auto,
    Into,
    Exact,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Move {
        sources: Vec<String>,
        destination: String,
        #[serde(default)]
        placement: Placement,
        #[serde(default = "enabled")]
        update_links: bool,
    },
    Redirect {
        source: String,
        replacement: String,
    },
}
fn enabled() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub vault: String,
    pub operation_id: HexId,
    pub action: Action,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Move {
    pub source: String,
    pub target: String,
    pub base_revision: HexId,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Redirect {
    pub source: String,
    pub base_revision: HexId,
    pub replacement: String,
    pub replacement_revision: HexId,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub version: u32,
    pub vault: String,
    pub operation_id: HexId,
    pub moves: Vec<Move>,
    pub redirect: Option<Redirect>,
    pub rewrites: Vec<Rewrite>,
    pub warnings: Vec<Warning>,
}

pub(crate) type Inventory<'a> = BTreeMap<&'a str, &'a Snapshot>;

pub fn plan(request: &Request, files: &[Snapshot]) -> DomainResult<Plan> {
    if request.vault.trim().is_empty() {
        return Err(invalid("a vault name is required"));
    }
    let mut files_by_path = BTreeMap::new();
    for file in files {
        VaultPath::new(&file.path)?;
        if files_by_path.insert(file.path.as_str(), file).is_some() {
            return Err(invalid(format!("duplicate snapshot for {}", file.path)));
        }
    }
    let mut result = Plan {
        version: PLAN_VERSION,
        vault: request.vault.clone(),
        operation_id: request.operation_id.clone(),
        moves: Vec::new(),
        redirect: None,
        rewrites: Vec::new(),
        warnings: Vec::new(),
    };
    let (patterns, update_links) = match &request.action {
        Action::Move {
            sources,
            destination,
            placement,
            update_links,
        } => {
            let (moves, patterns) =
                moves::expand(&files_by_path, sources, destination, *placement)?;
            result.moves = moves;
            (patterns, *update_links)
        }
        Action::Redirect {
            source,
            replacement,
        } => {
            let live = |path: &str| {
                files_by_path
                    .get(path)
                    .filter(|f| f.content != Content::Trashed)
                    .ok_or_else(|| invalid(format!("expected a live file at {path}")))
            };
            if source == replacement {
                return Err(invalid("a redirect needs a different live destination"));
            }
            result.redirect = Some(Redirect {
                source: source.clone(),
                base_revision: live(source)?.revision.clone(),
                replacement: replacement.clone(),
                replacement_revision: live(replacement)?.revision.clone(),
            });
            (vec![source.clone()], true)
        }
    };
    let (rewrites, warnings) = rewrite::inspect(
        &files_by_path,
        &result.moves,
        result.redirect.as_ref(),
        patterns,
        update_links,
    )?;
    result.rewrites = rewrites;
    result.warnings = warnings;
    result.validate(&request.vault)?;
    Ok(result)
}

impl Plan {
    /// Reject malformed or incompatible saved plans before the first mutation.
    pub fn validate(&self, vault: &str) -> DomainResult<()> {
        if self.version != PLAN_VERSION || self.vault != vault || vault.trim().is_empty() {
            return Err(invalid("plan version or vault does not match"));
        }
        if self.moves.is_empty() == self.redirect.is_none() {
            return Err(invalid("a plan requires moves or one redirect"));
        }
        let mut sources = BTreeMap::new();
        let mut targets = BTreeSet::new();
        for step in &self.moves {
            VaultPath::new(&step.source)?;
            VaultPath::new(&step.target)?;
            if sources
                .insert(step.source.as_str(), &step.base_revision)
                .is_some()
                || !targets.insert(step.target.as_str())
            {
                return Err(invalid("duplicate move source or target"));
            }
        }
        let paths: BTreeSet<_> = targets
            .iter()
            .copied()
            .chain(sources.keys().copied())
            .collect();
        if paths.len() != targets.len() + sources.len() {
            return Err(invalid("a move target collides with a selected source"));
        }
        for &path in &paths {
            let mut parent = path;
            while let Some((ancestor, _)) = parent.rsplit_once('/') {
                if paths.contains(ancestor)
                    && (targets.contains(ancestor) || targets.contains(path))
                {
                    return Err(invalid(format!(
                        "file and directory move paths overlap at {ancestor}"
                    )));
                }
                parent = ancestor;
            }
        }
        if let Some(redirect) = &self.redirect {
            VaultPath::new(&redirect.source)?;
            VaultPath::new(&redirect.replacement)?;
            if redirect.source == redirect.replacement {
                return Err(invalid("circular redirect"));
            }
        }
        let mut rewritten = BTreeSet::new();
        for rewrite in &self.rewrites {
            VaultPath::new(&rewrite.path)?;
            if !rewritten.insert(&rewrite.path)
                || targets.contains(rewrite.path.as_str())
                || sources
                    .get(rewrite.path.as_str())
                    .is_some_and(|r| **r != rewrite.base_revision)
                || self.redirect.as_ref().is_some_and(|r| {
                    r.source == rewrite.path
                        || r.replacement == rewrite.path
                            && r.replacement_revision != rewrite.base_revision
                })
            {
                return Err(invalid(format!(
                    "inconsistent rewrite for {}",
                    rewrite.path
                )));
            }
            rewrite.validate()?;
        }
        Ok(())
    }

    pub fn result_path<'a>(&'a self, path: &'a str) -> &'a str {
        self.moves
            .iter()
            .find(|m| m.source == path)
            .map_or(path, |m| m.target.as_str())
    }
}

pub fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidArgument(message.into())
}

#[cfg(test)]
mod tests;
