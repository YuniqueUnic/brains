//! Native publication, reconciliation and the guarded generation transition.
use super::{
    config::{Config, Space, chunks},
    provider::{Provider, unavailable},
    store::{Generation, State, Store},
};
use brains_adapter_fs::{FsBlobStore, FsHeadStore, FsRevisionStore, FsStore};
use brains_domain::{
    Capabilities, DomainResult, SemanticCapability, VaultPath, retrieval::DimensionControl,
};
use brains_ports::{
    BlobStore, FileProjection, HeadStore, RevisionStore, StoredHead, semantic::SemanticCandidates,
};
use futures::executor::block_on;
use std::{collections::BTreeMap, sync::Arc};

pub struct Engine {
    // Close Turso before the last filesystem owner releases the directory lock.
    db: Store,
    fs: FsStore,
    heads: FsHeadStore,
    provider: Provider,
    config: Arc<Config>,
    target: i64,
}

impl Engine {
    pub fn open(fs: FsStore, config: Arc<Config>, space: Space) -> DomainResult<Self> {
        let db = Store::open(&fs.vault_dir().join("semantic.turso.db"))?;
        let provider = Provider::new(fs.vault_dir())?;
        let heads = FsHeadStore::new(fs.clone());
        let target = db.target(&space)?;
        let engine = Self {
            fs,
            heads,
            db,
            provider,
            config,
            target,
        };
        // The previous process may have stopped after a HEAD commit, or run with semantic disabled.
        let current = engine.heads.with_snapshot(Ok)?;
        for generation in engine.db.generations(target)? {
            engine.db.cover(generation.id, &current)?;
        }
        Ok(engine)
    }

    fn inventory(&self, id: i64) -> DomainResult<bool> {
        let snapshot = self.heads.with_snapshot(Ok)?;
        self.db.cover(id, &snapshot)
    }
    fn current(&self, path: &str) -> DomainResult<Option<StoredHead>> {
        block_on(self.heads.get(&VaultPath::new(path)?))
    }
    fn projection(&self, head: &StoredHead) -> DomainResult<FileProjection> {
        let revisions = FsRevisionStore::new(self.fs.clone());
        let revision = block_on(revisions.get(&head.head.revision))?
            .ok_or_else(|| unavailable("HEAD has no immutable revision"))?;
        if revision.head()? != head.head {
            return Err(unavailable(
                "revision does not match its authoritative HEAD",
            ));
        }
        let blobs = FsBlobStore::new(self.fs.clone());
        let bytes = revision
            .content
            .as_ref()
            .map(|c| block_on(blobs.get(&c.key)))
            .transpose()?;
        Ok(brains_application::projection::build_projection(
            self.fs.vault(),
            &revision,
            bytes.as_deref(),
            revision.action == brains_domain::RevisionAction::Trash,
            brains_domain::Limits::default().max_text_bytes,
        ))
    }

    fn index(&self, g: &Generation, p: &FileProjection) -> DomainResult<()> {
        let ready = self.db.queue(g.id, &p.path, &p.revision)?;
        if let State::Failed(reason) = &g.state {
            return Err(unavailable(reason));
        }
        if ready {
            return Ok(());
        }
        if !p.deleted && p.kind.searchable() && !p.body.trim().is_empty() {
            let processed = self.db.chunk_count(g.id, &p.path)?;
            for (ordinal, text) in chunks(&p.body, g.space.chunk_chars)
                .enumerate()
                .skip(processed)
            {
                let vector = self.provider.embed(&self.config, &g.space, text)?;
                self.db.add_chunk(g.id, &p.path, ordinal, &vector)?;
            }
            if g.state == State::Active {
                self.db.active_health(g.id, "")?;
            }
        }
        self.db.ready(g.id, &p.path, &p.revision)
    }

    fn record_failure(
        &self,
        g: &Generation,
        error: &brains_domain::DomainError,
    ) -> DomainResult<()> {
        if g.state == State::Active {
            // Credentials and quota are checked live by every dispatch and capability read.
            match error {
                brains_domain::DomainError::ResourcePolicy(_)
                | brains_domain::DomainError::QuotaExceeded { .. } => Ok(()),
                _ => self.db.active_health(g.id, &error.to_string()),
            }
        } else if matches!(g.state, State::Failed(_)) {
            Ok(())
        } else {
            self.db.state(g.id, State::Failed(error.to_string()))?;
            eprintln!("brains: native semantic build failed: {error}");
            Ok(())
        }
    }

    fn target_first(&self) -> DomainResult<Vec<Generation>> {
        let mut generations = self.db.generations(self.target)?;
        generations.sort_by_key(|g| g.id != self.target);
        Ok(generations)
    }

    pub fn publish(&self, p: &FileProjection) -> DomainResult<()> {
        if self
            .current(&p.path)?
            .is_none_or(|h| h.head.revision.as_str() != p.revision)
        {
            return Ok(());
        }
        let mut failure = None;
        for g in self.target_first()? {
            if let Err(e) = self.index(&g, p) {
                self.record_failure(&g, &e)?;
                if g.id == self.target {
                    failure = Some(e);
                }
            } else if g.id == self.target && g.state != State::Active {
                match self.validate() {
                    Ok(true) => break, // Activation retired the old generation.
                    Ok(false) => {}
                    Err(error) => failure = Some(error),
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub fn remove(&self, path: &str, revision: Option<&str>) -> DomainResult<()> {
        // A purge may arrive after this path was recreated. Preserve the new revision.
        if let Some(current) = self.current(path)? {
            if revision.is_some_and(|r| r != current.head.revision.as_str()) {
                return Ok(());
            }
            return self.publish(&self.projection(&current)?);
        }
        for g in self.db.generations(self.target)? {
            self.db.remove(g.id, path)?;
        }
        self.validate().map(|_| ())
    }

    pub fn retry(&self) -> DomainResult<usize> {
        let mut updated = 0;
        let snapshot = self.heads.with_snapshot(Ok)?;
        for g in self.db.generations(self.target)? {
            let covered = self.db.cover(g.id, &snapshot)?;
            if g.id == self.target
                && g.state == State::Active
                && covered
                && !g.last_error.is_empty()
            {
                // Explicit repair can confirm recovery even if all stored vectors are current.
                match self.probe(&g) {
                    Ok(()) => self.db.active_health(g.id, "")?,
                    Err(error) => self.record_failure(&g, &error)?,
                }
            }
            if g.id == self.target && matches!(g.state, State::Failed(_) | State::Validating) {
                self.db.state(g.id, State::Building)?;
                updated += 1;
            }
        }
        if snapshot.is_empty() {
            self.validate()?;
        }
        Ok(updated)
    }

    pub fn reconcile(&self, limit: usize) -> DomainResult<usize> {
        let mut count = 0;
        if limit == 0 {
            return Ok(count);
        }
        for g in self.target_first()? {
            if matches!(g.state, State::Failed(_)) {
                continue;
            }
            for path in self.db.pending(g.id, limit - count)? {
                if let Some(head) = self.current(&path)? {
                    if let Err(e) = self.index(&g, &self.projection(&head)?) {
                        self.record_failure(&g, &e)?;
                        return Err(e);
                    }
                } else {
                    self.db.remove(g.id, &path)?;
                }
                count += 1;
            }
            if g.id == self.target {
                self.validate()?;
                if !matches!(g.state, State::Active) {
                    break;
                }
            }
            if count == limit {
                break;
            }
        }
        Ok(count)
    }

    fn probe(&self, generation: &Generation) -> DomainResult<()> {
        let vector = self.provider.embed(
            &self.config,
            &generation.space,
            "Semantic retrieval readiness",
        )?;
        let candidates = self.db.nearest(generation.id, &vector, 1)?;
        if candidates.items.is_empty() && self.db.has_vectors(generation.id)? {
            return Err(unavailable(
                "retrieval probe did not return an indexed revision",
            ));
        }
        Ok(())
    }

    /// Startup never contacts a model. Only publication or explicit maintenance can validate a build.
    fn validate(&self) -> DomainResult<bool> {
        let Some(g) = self.db.generations(self.target)?.into_iter().find(|g| {
            g.id == self.target && matches!(g.state, State::Building | State::Validating)
        }) else {
            return Ok(false);
        };
        if !self.db.pending(g.id, 1)?.is_empty() || !self.inventory(g.id)? {
            return Ok(false);
        }
        self.db.state(g.id, State::Validating)?;
        if let Err(error) = self.probe(&g) {
            self.record_failure(&g, &error)?;
            return Err(error);
        }
        // The HTTP call ran without a namespace lock. Compare every current HEAD again
        // and publish the active pointer before a concurrent mutation can change this view.
        let activated = self.heads.with_snapshot(|heads| {
            if self.db.cover(g.id, &heads)? {
                self.db.activate(g.id)?;
                Ok(true)
            } else {
                self.db.state(g.id, State::Building)?;
                Ok(false)
            }
        })?;
        if activated && let Err(error) = self.db.prune_superseded(g.id) {
            // The active pointer is already durable. Opening the vault retries this cleanup.
            eprintln!("brains: superseded semantic storage cleanup deferred: {error}");
        }
        Ok(activated)
    }

    pub fn query(&self, text: &str, limit: usize) -> DomainResult<SemanticCandidates> {
        let g = self
            .db
            .generations(self.target)?
            .into_iter()
            .find(|g| g.state == State::Active)
            .ok_or_else(|| unavailable("semantic generation is not retrieval-ready"))?;
        let result = self
            .provider
            .embed(&self.config, &g.space, text)
            .and_then(|v| self.db.nearest(g.id, &v, limit));
        match &result {
            Ok(_) => self.db.active_health(g.id, "")?,
            Err(error) => self.record_failure(&g, error)?,
        }
        result
    }

    pub fn capability(&self) -> DomainResult<(SemanticCapability, Option<Space>)> {
        let generations = self.db.generations(self.target)?;
        let Some(g) = generations
            .iter()
            .find(|g| g.state == State::Active)
            .or_else(|| generations.iter().find(|g| g.id == self.target))
        else {
            return Ok((
                Capabilities::semantic_unavailable("semantic generation is missing"),
                None,
            ));
        };
        let reason = match &g.state {
            State::Active => (!g.last_error.is_empty()).then(|| g.last_error.clone()),
            State::Building => {
                Some("building; use reindex to submit and validate current revisions".into())
            }
            State::Validating => Some("validating retrieval".into()),
            State::Failed(reason) => Some(reason.clone()),
        };
        Ok((
            SemanticCapability {
                model_id: g.space.model.clone(),
                dimensions: g.space.dimensions,
                vector_index_version: g.space.version,
                dimension_control: Some(DimensionControl {
                    mode: "fixed".into(),
                    supported: vec![g.space.dimensions],
                    minimum: None,
                    maximum: None,
                }),
                model_modalities: Some(vec!["text".into()]),
                accepted_inputs: Some(vec!["text".into()]),
                unavailable_reason: reason,
            },
            (g.state == State::Active).then(|| g.space.clone()),
        ))
    }
    pub fn states(&self) -> DomainResult<BTreeMap<String, u64>> {
        self.db.counts(self.target)
    }
}
