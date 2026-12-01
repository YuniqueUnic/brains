use brains_domain::{DomainResult, SemanticCapability, retrieval::RankingPolicy};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::FileProjection;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SemanticCandidate {
    pub revision: String,
    pub score: f64,
}

pub struct SemanticCandidates {
    pub items: Vec<SemanticCandidate>,
    pub complete: bool,
}

/// A revision excluded from a native model space, visible to whole-vault administrators.
pub struct SkippedRevision {
    pub model_id: String,
    pub path: String,
    pub revision: String,
    pub reason: String,
}

/// Background processing can remove stale sources without publishing new ones.
#[derive(Clone, Copy)]
pub enum SemanticWork {
    All,
    Deletions,
}

/// Managed retrieval publishes source projections, not precomputed vectors.
pub trait SemanticRetriever: Send + Sync {
    fn capability(&self) -> SemanticCapability;
    fn ranking(&self) -> &RankingPolicy;
    fn publish<'a>(&'a self, projection: &'a FileProjection) -> BoxFuture<'a, DomainResult<()>>;
    fn remove<'a>(
        &'a self,
        path: &'a str,
        revision: Option<&'a str>,
    ) -> BoxFuture<'a, DomainResult<()>>;
    fn query<'a>(&'a self, text: &'a str) -> BoxFuture<'a, DomainResult<SemanticCandidates>>;
    /// An explicit whole-vault maintenance request may resume paused work,
    /// including deletion jobs whose source HEAD has already been purged.
    fn retry_failed(
        &self,
        limit: usize,
        intent: brains_domain::semantic_status::ReindexIntent,
    ) -> BoxFuture<'_, DomainResult<usize>>;
    fn background_work(&self) -> SemanticWork;
    fn reconcile(&self, work: SemanticWork, limit: usize) -> BoxFuture<'_, DomainResult<usize>>;
    fn skipped_revisions(
        &self,
        _limit: usize,
    ) -> BoxFuture<'_, DomainResult<Vec<SkippedRevision>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Per-state counters for queue-backed providers.
    fn queue_counts(&self) -> BoxFuture<'_, DomainResult<std::collections::BTreeMap<String, u64>>> {
        Box::pin(async { Ok(Default::default()) })
    }
}
