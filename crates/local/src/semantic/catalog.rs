//! The filesystem owns HEADs. The catalog serializes short projection changes and serves status.
use super::{
    config::Space,
    provider::unavailable,
    store::{Generation, State, Store},
};
use brains_adapter_fs::{FsBlobStore, FsHeadStore, FsRevisionStore, FsStore};
use brains_domain::{
    DomainResult, SemanticCapability, VaultPath, retrieval::DimensionControl,
    semantic_status::ProjectionStatus,
};
use brains_ports::{BlobStore, FileProjection, HeadStore, RevisionStore, StoredHead};
use futures::executor::block_on;
use std::{
    collections::BTreeSet,
    sync::{Mutex, Weak, mpsc::Receiver},
};

pub struct Catalog {
    // Close the connection before the filesystem releases the data-directory lock.
    pub db: Store,
    pub heads: FsHeadStore,
    pub target: i64,
    changes: Receiver<String>,
    dirty: BTreeSet<String>,
}

#[derive(Clone)]
pub struct Access(pub Weak<Mutex<Catalog>>);
impl Access {
    pub fn with<T>(&self, action: impl FnOnce(&mut Catalog) -> DomainResult<T>) -> DomainResult<T> {
        let catalog = self
            .0
            .upgrade()
            .ok_or_else(|| unavailable("native semantic vault closed"))?;
        let mut catalog = catalog
            .lock()
            .map_err(|_| unavailable("semantic catalog lock poisoned"))?;
        catalog.register_changes()?;
        action(&mut catalog)
    }
}

impl Catalog {
    pub fn open(fs: FsStore, space: &Space) -> DomainResult<Self> {
        let db = Store::open(&fs.vault_dir().join("semantic.turso.db"))?;
        let heads = FsHeadStore::new(fs);
        let changes = heads.observe_changes()?;
        let target = db.target(space)?;
        let mut catalog = Self {
            heads,
            db,
            target,
            changes,
            dirty: BTreeSet::new(),
        };
        // Covers crash recovery and writes made while the adapter was disabled. No provider call.
        let snapshot = block_on(catalog.heads.list(None, None, usize::MAX))?;
        for g in catalog.generations()? {
            catalog.db.cover(g.id, &snapshot)?;
            if matches!(g.state, State::Validating) {
                catalog.db.state(g.id, State::Building(None))?;
            }
        }
        catalog.register_changes()?;
        Ok(catalog)
    }
    pub fn generations(&self) -> DomainResult<Vec<Generation>> {
        self.db.generations(self.target)
    }
    pub fn current(&self, path: &str) -> DomainResult<Option<StoredHead>> {
        block_on(self.heads.get(&VaultPath::new(path)?))
    }
    pub fn register_changes(&mut self) -> DomainResult<()> {
        self.dirty.extend(self.changes.try_iter());
        if self.dirty.is_empty() {
            return Ok(());
        }
        let generations = self.generations()?;
        while let Some(path) = self.dirty.first().cloned() {
            let head = self.current(&path)?;
            for g in &generations {
                match &head {
                    Some(h) => {
                        self.db.queue(g.id, &path, h.head.revision.as_str())?;
                    }
                    None => self.db.remove(g.id, &path)?,
                }
            }
            self.dirty.remove(&path);
        }
        Ok(())
    }
    pub fn projection(&self, path: &str) -> DomainResult<Option<FileProjection>> {
        let Some(head) = self.current(path)? else {
            return Ok(None);
        };
        let fs = self.heads.store();
        let revision = block_on(FsRevisionStore::new(fs.clone()).get(&head.head.revision))?
            .ok_or_else(|| unavailable("HEAD has no immutable revision"))?;
        if revision.head()? != head.head {
            return Err(unavailable(
                "revision does not match its authoritative HEAD",
            ));
        }
        let blobs = FsBlobStore::new(fs.clone());
        let bytes = revision
            .content
            .as_ref()
            .map(|c| block_on(blobs.get(&c.key)))
            .transpose()?;
        Ok(Some(brains_application::projection::build_projection(
            fs.vault(),
            &revision,
            bytes.as_deref(),
            revision.action == brains_domain::RevisionAction::Trash,
            brains_domain::Limits::default().max_text_bytes,
        )))
    }
    pub fn prepare_probe(&self) -> DomainResult<Option<(Generation, u64)>> {
        let Some(target) = self.generations()?.into_iter().find(|g| {
            g.id == self.target && matches!(g.state, State::Building(_) | State::Validating)
        }) else {
            return Ok(None);
        };
        if !self.db.pending(target.id, 1)?.is_empty() {
            return Ok(None);
        }
        // The subscription covers every mutation since the startup inventory; no full rescan is needed.
        let sequence = self.heads.sequence();
        self.db.state(target.id, State::Validating)?;
        Ok(Some((target, sequence)))
    }
    pub fn activate(&mut self, id: i64, sequence: u64) -> DomainResult<bool> {
        // A change may already be registered before the probe started or after it returned.
        self.register_changes()?;
        if self.db.pending(id, 1)?.is_empty()
            && self
                .heads
                .if_unchanged(sequence, || self.db.activate(id))?
                .is_some()
        {
            if let Err(error) = self.db.prune_superseded(id) {
                tracing::warn!(%error, "superseded semantic projection cleanup deferred");
            }
            return Ok(true);
        }
        self.db.state(id, State::Building(None))?;
        Ok(false)
    }
    pub fn capability(&self) -> DomainResult<(SemanticCapability, Option<Space>)> {
        let generations = self.generations()?;
        let target = generations
            .iter()
            .find(|g| g.id == self.target)
            .ok_or_else(|| unavailable("semantic generation missing"))?;
        let active = generations
            .iter()
            .find(|g| matches!(g.state, State::Active));
        let serving = active.unwrap_or(target);
        let reason = match &serving.state {
            State::Active => serving.active_health.clone(),
            State::AwaitingReindex => Some(State::REINDEX_MESSAGE.into()),
            State::Building(Some(w)) => Some(w.message.clone()),
            State::Building(None) => Some("building semantic projection".into()),
            State::Validating => Some("validating retrieval".into()),
            State::Rejected(reason) => Some(reason.clone()),
        };
        Ok((
            SemanticCapability {
                projection: Some(ProjectionStatus {
                    target: self.db.status(target)?,
                    previous: active
                        .filter(|g| g.id != self.target)
                        .map(|g| self.db.status(g))
                        .transpose()?,
                }),
                model_id: serving.space.model.clone(),
                dimensions: serving.space.dimensions,
                vector_index_version: serving.space.version,
                unavailable_reason: reason,
                dimension_control: Some(DimensionControl {
                    mode: "fixed".into(),
                    supported: vec![serving.space.dimensions],
                    minimum: None,
                    maximum: None,
                }),
                model_modalities: Some(vec!["text".into()]),
                accepted_inputs: Some(vec!["text".into()]),
            },
            active.map(|g| g.space.clone()),
        ))
    }
}
