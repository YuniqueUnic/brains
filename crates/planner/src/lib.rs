//! Plan vault refactorings from pinned file snapshots without reading or changing storage.

mod history;
mod inverse;
mod moves;
mod references;
mod resume;
mod rewrite;
mod syntax;
#[cfg(target_arch = "wasm32")]
mod wasm;

use std::collections::{BTreeMap, BTreeSet};

use brains_domain::{DomainError, DomainResult, HexId, VaultPath};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use history::{HistoryPoint, HistoryRecord, HistoryWalk};
pub use inverse::{InverseReceipt, InverseWrite, inverse_transfer};

pub const PLAN_VERSION: u32 = 1;
pub use moves::check_move_spellings;
pub use references::{
    Backlinks, CandidateQueries, ReviewedLinks, candidate_queries, referrers, remaining_backlinks,
};
pub use resume::{NextStep, Receipt};
pub use rewrite::{Edit, Rewrite, RewriteBase, Warning, WarningKind};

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
pub struct FileMove {
    pub source: String,
    pub target: String,
    pub base_revision: HexId,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RedirectSource {
    pub source: String,
    pub base_revision: HexId,
    pub replacement: String,
    pub replacement_revision: HexId,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedPlacement {
    Into,
    Exact,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub version: u32,
    pub vault: String,
    pub operation_id: HexId,
    pub rewrites: Vec<Rewrite>,
    pub warnings: Vec<Warning>,
}

/// A saved move contains the exact target of every file, even after a partially completed folder rename.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Plan {
    Move {
        review: Review,
        #[serde(default = "enabled")]
        update_links: bool,
        placement: ResolvedPlacement,
        moves: Vec<FileMove>,
    },
    Redirect {
        review: Review,
        redirect: RedirectSource,
    },
}

pub(crate) type Inventory<'a> = BTreeMap<&'a str, &'a Snapshot>;

fn inventory(files: &[Snapshot]) -> DomainResult<Inventory<'_>> {
    let mut files_by_path = BTreeMap::new();
    for file in files {
        VaultPath::new(&file.path)?;
        if files_by_path.insert(file.path.as_str(), file).is_some() {
            return Err(invalid(format!("duplicate snapshot for {}", file.path)));
        }
    }
    Ok(files_by_path)
}

pub fn plan(request: &Request, files: &[Snapshot]) -> DomainResult<Plan> {
    if request.vault.trim().is_empty() {
        return Err(invalid("a vault name is required"));
    }
    let files_by_path = inventory(files)?;
    let review = |rewrites, warnings| Review {
        version: PLAN_VERSION,
        vault: request.vault.clone(),
        operation_id: request.operation_id.clone(),
        rewrites,
        warnings,
    };
    let result = match &request.action {
        Action::Move {
            sources,
            destination,
            placement,
            update_links,
        } => {
            let expansion = moves::expand(&files_by_path, sources, destination, *placement)?;
            check_move_spellings(files_by_path.keys().copied(), &expansion.moves)?;
            let (rewrites, warnings) = rewrite::inspect(
                &files_by_path,
                &expansion.moves,
                None,
                expansion.patterns,
                *update_links,
            )?;
            Plan::Move {
                review: review(rewrites, warnings),
                update_links: *update_links,
                placement: expansion.placement,
                moves: expansion.moves,
            }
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
            let redirect = RedirectSource {
                source: source.clone(),
                base_revision: live(source)?.revision.clone(),
                replacement: replacement.clone(),
                replacement_revision: live(replacement)?.revision.clone(),
            };
            let (rewrites, warnings) = rewrite::inspect(
                &files_by_path,
                &[],
                Some(&redirect),
                vec![source.clone()],
                true,
            )?;
            Plan::Redirect {
                review: review(rewrites, warnings),
                redirect,
            }
        }
    };
    result.validate(&request.vault)?;
    Ok(result)
}

/// Plan a set of individually named, revision-pinned working-copy renames together.
pub fn plan_file_moves(
    vault: String,
    operation_id: HexId,
    moves: &[FileMove],
    files: &[Snapshot],
    update_links: bool,
) -> DomainResult<Plan> {
    let inventory = inventory(files)?;
    let mut patterns = Vec::new();
    for step in moves {
        let single = moves::expand(
            &inventory,
            std::slice::from_ref(&step.source),
            &step.target,
            Placement::Exact,
        )?;
        if single.moves.as_slice() != std::slice::from_ref(step) {
            return Err(invalid(format!(
                "source no longer matches the checkout revision: {}",
                step.source
            )));
        }
        patterns.extend(single.patterns);
    }
    check_move_spellings(inventory.keys().copied(), moves)?;
    let (rewrites, warnings) = rewrite::inspect(&inventory, moves, None, patterns, update_links)?;
    let plan = Plan::Move {
        update_links,
        review: Review {
            version: PLAN_VERSION,
            vault: vault.clone(),
            operation_id,
            rewrites,
            warnings,
        },
        placement: ResolvedPlacement::Exact,
        moves: moves.to_vec(),
    };
    plan.validate(&vault)?;
    Ok(plan)
}

impl Plan {
    pub fn review(&self) -> &Review {
        match self {
            Self::Move { review, .. } | Self::Redirect { review, .. } => review,
        }
    }
    pub fn moves(&self) -> &[FileMove] {
        match self {
            Self::Move { moves, .. } => moves,
            Self::Redirect { .. } => &[],
        }
    }
    /// The original, immutable note used for preview. A moved target must later use its copy revision for CAS.
    pub fn input<'a>(&'a self, rewrite: &'a Rewrite) -> DomainResult<(&'a str, &'a HexId)> {
        match &rewrite.base {
            RewriteBase::Original { revision } => Ok((&rewrite.path, revision)),
            RewriteBase::AfterMove { source } => self
                .moves()
                .iter()
                .find(|m| m.source == *source && m.target == rewrite.path)
                .map(|m| (m.source.as_str(), &m.base_revision))
                .ok_or_else(|| invalid("rewrite refers to a missing move")),
        }
    }
    pub fn validate(&self, vault: &str) -> DomainResult<()> {
        let review = self.review();
        if review.version != PLAN_VERSION || review.vault != vault || vault.trim().is_empty() {
            return Err(invalid("plan version or vault does not match"));
        }
        let mut sources = BTreeSet::new();
        let mut targets = BTreeSet::new();
        match self {
            Self::Move { moves, .. } => {
                if moves.is_empty() {
                    return Err(invalid("empty move plan"));
                }
                for step in moves {
                    VaultPath::new(&step.source)?;
                    VaultPath::new(&step.target)?;
                    if !sources.insert(step.source.as_str())
                        || !targets.insert(step.target.as_str())
                    {
                        return Err(invalid("duplicate move source or target"));
                    }
                }
                check_move_spellings(sources.iter().copied(), moves)?;
                let paths: BTreeSet<_> = sources.union(&targets).copied().collect();
                if paths.len() != sources.len() + targets.len() {
                    return Err(invalid("move target collides with a selected source"));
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
            }
            Self::Redirect { redirect, .. } => {
                VaultPath::new(&redirect.source)?;
                VaultPath::new(&redirect.replacement)?;
                if redirect.source == redirect.replacement {
                    return Err(invalid("circular redirect"));
                }
            }
        }
        let mut rewritten = BTreeSet::new();
        for edit in &review.rewrites {
            VaultPath::new(&edit.path)?;
            let (original, revision) = self.input(edit)?;
            if !rewritten.insert(original)
                || matches!(edit.base, RewriteBase::Original { .. })
                    && (sources.contains(original) || targets.contains(original))
                || matches!(self,Self::Redirect{redirect,..} if original==redirect.source || original==redirect.replacement && revision!=&redirect.replacement_revision)
            {
                return Err(invalid(format!("inconsistent rewrite for {}", edit.path)));
            }
            edit.validate()?;
        }
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidArgument(message.into())
}

#[cfg(test)]
mod tests;
