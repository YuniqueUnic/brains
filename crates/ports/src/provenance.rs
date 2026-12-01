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

/// Receipts are immutable. Publishing the watermark after the last page makes
/// partial rebuilds retryable without claiming the entire chain is covered.
pub struct ReceiptPage {
    pub chain: String,
    pub receipts: Vec<(i64, Receipt)>,
    pub publish: Option<CoveredHead>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CoveredChain {
    pub chain: String,
    pub root: String,
}

pub struct CoveredHead {
    pub path: String,
    pub revision: String,
    pub generation: i64,
    pub root: String,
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
pub type PathRange = (String, Option<String>);

pub const SCHEMA: &str = include_str!("../../../migrations/d1/0007_move_provenance.sql");
pub const COVERAGE: &str = "SELECT chain, root FROM provenance_coverage WHERE path = ?1 AND head = ?2 ORDER BY chain LIMIT 1";
pub const WRITE_RECEIPTS: &str = include_str!("../../../migrations/provenance_receipts.sql");
pub const PUBLISH: &str = "INSERT INTO provenance_coverage(path, chain, head, generation, root)
    VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(path, chain) DO UPDATE SET
    head = excluded.head, generation = excluded.generation
    WHERE excluded.generation > provenance_coverage.generation";
pub const MATCHED_COPIES: &str = include_str!("../../../migrations/provenance_destination.sql");
