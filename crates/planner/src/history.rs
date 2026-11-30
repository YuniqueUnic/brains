//! Walk only the immutable parents of a copy's pinned origin.
use brains_domain::DomainResult;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Deserialize, Serialize, PartialOrd, Ord, PartialEq, Eq)]
pub struct HistoryPoint {
    pub path: String,
    pub revision: String,
}

#[derive(Deserialize)]
pub struct HistoryRecord {
    pub path: String,
    pub revision: String,
    pub parent: Option<String>,
    pub copied_from: Option<HistoryPoint>,
}

#[derive(Clone, Default)]
pub struct HistoryWalk {
    next: Option<HistoryPoint>,
    visited: BTreeSet<HistoryPoint>,
}

impl HistoryWalk {
    pub fn after_page(root: HistoryRecord) -> Self {
        Self {
            next: if root.parent.is_none() {
                root.copied_from
            } else {
                None
            },
            ..Default::default()
        }
    }
    pub fn next(&self) -> Option<&HistoryPoint> {
        self.next.as_ref()
    }
    pub fn accept(&mut self, record: HistoryRecord) -> DomainResult<()> {
        let current = HistoryPoint {
            path: record.path.clone(),
            revision: record.revision,
        };
        if self.next.as_ref() != Some(&current) {
            return Err(crate::invalid(
                "history response differs from its pinned path and revision",
            ));
        }
        self.visited.insert(current);
        self.next = record
            .parent
            .map(|revision| HistoryPoint {
                path: record.path,
                revision,
            })
            .or(record.copied_from);
        if self.next.as_ref().is_some_and(|p| self.visited.contains(p)) {
            return Err(crate::invalid("cyclic copy provenance"));
        }
        Ok(())
    }
}
