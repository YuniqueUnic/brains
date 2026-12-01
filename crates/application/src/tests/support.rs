//! Test seams for business tests: the production stack (fs store + Turso
//! index) plus injectable failure wrappers for fault-injection scenarios
//! (design §8.4, §17.2: 故障注入是验收的一部分).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::Vault;
use brains_adapter_fs::{FsBlobStore, FsHeadStore, FsRevisionStore, FsStore};
use brains_adapter_turso::TursoIndex;
use brains_domain::{CursorSigner, Limits, Principal, Scope};
use brains_ports::{
    FileProjection, IndexStore, LinkRow, ListFilter, ListRow, LiteralRow, MetaFilter,
};

/// A real vault backed by real adapters, in a temp directory.
pub struct TestVault {
    pub vault: Vault<FsHeadStore, FsRevisionStore, FsBlobStore, TursoIndex>,
    pub dir: tempfile::TempDir,
}

pub fn owner_principal() -> Principal {
    Principal {
        actor: "token:test-owner".into(),
        scopes: vec![
            Scope::parse("read:/").unwrap(),
            Scope::parse("write:/").unwrap(),
            Scope::parse("admin:/").unwrap(),
        ],
    }
}

pub fn limited_principal(prefix: &str) -> Principal {
    Principal {
        actor: "token:test-limited".into(),
        scopes: vec![
            Scope::parse(&format!("read:{prefix}")).unwrap(),
            Scope::parse(&format!("write:{prefix}")).unwrap(),
        ],
    }
}

pub fn open_vault() -> TestVault {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::create(dir.path(), "default").unwrap();
    let index = TursoIndex::open(&dir.path().join("index.db")).unwrap();
    let vault = Vault::new(
        FsHeadStore::new(store.clone()),
        FsRevisionStore::new(store.clone()),
        FsBlobStore::new(store),
        index,
        "default".into(),
        Limits::default(),
        CursorSigner::new([9u8; 32]),
    );
    TestVault { vault, dir }
}

/// IndexStore wrapper whose first `fail_after` upserts succeed and every
/// later one fails — modeling "HEAD committed, index write failed" (§8.4).
pub struct FlakyIndex {
    inner: TursoIndex,
    upserts: AtomicUsize,
    pub fail_after: usize,
    pub broken: Arc<AtomicUsize>,
}

impl FlakyIndex {
    pub fn new(inner: TursoIndex, fail_after: usize, broken: Arc<AtomicUsize>) -> Self {
        Self {
            inner,
            upserts: AtomicUsize::new(0),
            fail_after,
            broken,
        }
    }
}

impl IndexStore for FlakyIndex {
    async fn covered_chain(
        &self,
        path: &str,
    ) -> brains_domain::DomainResult<Option<brains_ports::provenance::CoveredChain>> {
        self.inner.covered_chain(path).await
    }
    async fn index_receipts(
        &self,
        page: &brains_ports::provenance::ReceiptPage<'_>,
    ) -> brains_domain::DomainResult<()> {
        self.inner.index_receipts(page).await
    }
    async fn matched_copies(
        &self,
        key: &brains_ports::provenance::TransferKey<'_>,
        source_chain: &str,
        source_generation: i64,
        ranges: &[brains_ports::provenance::PathRange],
    ) -> brains_domain::DomainResult<Vec<brains_ports::provenance::CopyTarget>> {
        self.inner
            .matched_copies(key, source_chain, source_generation, ranges)
            .await
    }

    fn full_text_search(&self) -> brains_domain::FullTextSearch {
        self.inner.full_text_search()
    }

    async fn upsert(&self, projection: &FileProjection) -> brains_domain::DomainResult<()> {
        let count = self.upserts.fetch_add(1, Ordering::SeqCst);
        if count >= self.fail_after {
            self.broken.fetch_add(1, Ordering::SeqCst);
            return Err(brains_domain::DomainError::IndexUnavailable(
                "injected index failure".into(),
            ));
        }
        self.inner.upsert(projection).await
    }

    async fn remove_path(
        &self,
        path: &str,
        chain: Option<&brains_ports::provenance::CoveredChain>,
    ) -> brains_domain::DomainResult<()> {
        self.inner.remove_path(path, chain).await
    }

    async fn scan_literal(
        &self,
        _prefix: Option<&str>,
        _after: &str,
        _limit: usize,
        _query: &str,
        _tags: &[String],
        _meta: &MetaFilter,
    ) -> brains_domain::DomainResult<Vec<LiteralRow>> {
        Err(brains_domain::DomainError::IndexUnavailable(
            "index unavailable".into(),
        ))
    }

    async fn search_fts(
        &self,
        _query: &str,
        _prefix: Option<&str>,
        _tags: &[String],
        _meta: &MetaFilter,
        _offset: usize,
        _limit: usize,
    ) -> brains_domain::DomainResult<Vec<(String, String, String)>> {
        Err(brains_domain::DomainError::IndexUnavailable(
            "index unavailable".into(),
        ))
    }

    async fn list_files(
        &self,
        filter: &ListFilter,
        after_path: Option<&str>,
        after_updated: Option<&str>,
        limit: usize,
    ) -> brains_domain::DomainResult<Vec<ListRow>> {
        // Listing falls through to the healthy inner index by design: the
        // degraded-vault tests focus on search/upsert behavior.
        self.inner
            .list_files(filter, after_path, after_updated, limit)
            .await
    }

    async fn links_outbound(
        &self,
        path: &str,
        after: Option<&str>,
        limit: usize,
    ) -> brains_domain::DomainResult<Vec<LinkRow>> {
        self.inner.links_outbound(path, after, limit).await
    }

    async fn links_backlinks(
        &self,
        path: &str,
        after: Option<&str>,
        limit: usize,
    ) -> brains_domain::DomainResult<Vec<LinkRow>> {
        self.inner.links_backlinks(path, after, limit).await
    }

    async fn files_count(&self) -> brains_domain::DomainResult<u64> {
        self.inner.files_count().await
    }
}

// Convenience: put text content and return the mutation outcome.
pub async fn put_text<VH, VR, VB, VI>(
    vault: &Vault<VH, VR, VB, VI>,
    principal: &Principal,
    path: &str,
    body: &str,
    precondition: crate::Precondition,
) -> brains_domain::DomainResult<crate::MutationOutcome>
where
    VH: brains_ports::HeadStore + Send + Sync,
    VR: brains_ports::RevisionStore + Send + Sync,
    VB: brains_ports::BlobStore + Send + Sync,
    VI: brains_ports::IndexStore + Send + Sync,
{
    let path = brains_domain::VaultPath::new(path).unwrap();
    vault
        .put_file(
            principal,
            crate::commit::CommitInput {
                path: &path,
                content: body.as_bytes(),
                media_type: None,
                actor: principal.actor.clone(),
                operation_id: brains_domain::HexId::generate(),
                precondition,
                executable: Some(false),
                copied_from: None,
            },
        )
        .await
}
