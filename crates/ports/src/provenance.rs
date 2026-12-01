//! Reachable history facts used by the native and Worker derived indexes.

use brains_domain::{Revision, RevisionAction};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Receipt {
    Copy {
        target: String,
        target_revision: String,
        source: String,
        source_revision: String,
        operation: String,
    },
    Trash {
        path: String,
        revision: String,
        parent_revision: String,
        operation: String,
    },
}

impl Receipt {
    pub fn from_revision(revision: &Revision) -> Option<Self> {
        match (&revision.action, &revision.parent, &revision.copied_from) {
            (RevisionAction::Copy, None, Some(origin)) => Some(Self::Copy {
                target: revision.path.clone(),
                target_revision: revision.revision.to_string(),
                source: origin.path.clone(),
                source_revision: origin.revision.to_string(),
                operation: revision.operation_id.to_string(),
            }),
            (RevisionAction::Trash, Some(parent), _) => Some(Self::Trash {
                path: revision.path.clone(),
                revision: revision.revision.to_string(),
                parent_revision: parent.to_string(),
                operation: revision.operation_id.to_string(),
            }),
            _ => None,
        }
    }
}

/// A path owns one chain. Only its owner may stage receipts or advance its watermark.
pub struct ReceiptPage<'a> {
    pub path: &'a str,
    pub chain: &'a str,
    pub snapshot: &'a str,
    pub anchor: &'a str,
    pub start: Option<ChainStart<'a>>,
    pub receipts: Vec<(i64, Receipt)>,
    pub publish: Option<CoveredHead<'a>>,
}

pub struct ChainStart<'a> {
    pub head: &'a str,
    pub generation: i64,
    pub previous: Option<&'a CoveredChain>,
}

#[derive(Debug, Deserialize)]
pub struct CoveredChain {
    pub chain: String,
    /// Pinned snapshot during the initial rebuild, then the last covered HEAD.
    pub head: String,
    pub generation: i64,
    /// Absent until the initial walk reaches its immutable root.
    pub root: Option<String>,
}

impl CoveredChain {
    pub fn covers(&self, head: &str) -> bool {
        self.root.is_some() && self.head == head
    }
}

pub struct CoveredHead<'a> {
    pub generation: i64,
    pub root: &'a str,
}

pub struct TransferKey<'a> {
    pub source: &'a str,
    pub revision: &'a str,
    pub operation: &'a str,
}

#[derive(Debug, Deserialize)]
pub struct CopyTarget {
    pub path: String,
    pub revision: String,
}

/// Inclusive lower and exclusive upper bound of a visible range of logical paths.
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct PathRange {
    pub lower: String,
    pub upper: Option<String>,
}

pub const SCHEMA: &str = include_str!("../../../migrations/d1/0007_move_provenance.sql");
pub const COVERAGE: &str =
    "SELECT chain, head, generation, root FROM provenance_coverage WHERE path = ?1";
pub const START: &str = "INSERT INTO provenance_coverage(path, chain, head, generation, root)
    SELECT ?1, ?2, ?3, ?4, NULL WHERE ?5 IS NULL OR EXISTS
        (SELECT 1 FROM provenance_coverage WHERE path = ?1 AND chain = ?5 AND head = ?6)
    ON CONFLICT(path) DO UPDATE SET chain = excluded.chain, head = excluded.head,
        generation = excluded.generation, root = NULL
    WHERE provenance_coverage.chain = ?5 AND provenance_coverage.head = ?6";
pub const WRITE_RECEIPTS: &str = include_str!("../../../migrations/provenance_receipts.sql");
pub const PUBLISH: &str = "UPDATE provenance_coverage SET head = ?3, generation = ?4, root = ?5
    WHERE path = ?1 AND chain = ?2 AND head = ?6 AND (root IS NULL OR generation < ?4)";
pub const MATCHED_COPIES: &str = include_str!("../../../migrations/provenance_destination.sql");
pub const REMOVE_FILE: &str = "DELETE FROM files WHERE path = ?1 AND NOT EXISTS
    (SELECT 1 FROM provenance_coverage WHERE path = ?1 AND (chain IS NOT ?2 OR head IS NOT ?3))";
pub const RELEASE: &str =
    "DELETE FROM provenance_coverage WHERE path = ?1 AND chain = ?2 AND head = ?3";
