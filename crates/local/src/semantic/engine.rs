//! Remote work runs without holding database, filesystem, or admission locks.
use super::{
    catalog::Access,
    config::{Config, chunks},
    provider::{EmbedError, Provider, Vector, cooling_down, unavailable},
    store::{Generation, State},
};
use brains_domain::DomainResult;
use brains_ports::{FileProjection, semantic::SemanticCandidates};
use std::sync::Arc;

pub struct Engine {
    pub catalog: Access,
    pub provider: Provider,
    pub config: Arc<Config>,
}
impl Engine {
    fn record_stop(&self, g: &Generation, error: &EmbedError) -> DomainResult<()> {
        self.catalog.with(|c| {
            if matches!(g.state, State::Active) {
                if matches!(error, EmbedError::Local(_)) {
                    return Ok(());
                }
                c.db.active_health(g.id, Some(&error.domain().to_string()))
            } else {
                let state = match error {
                    EmbedError::Local(w) | EmbedError::Waiting(w) => {
                        State::Building(Some(w.clone()))
                    }
                    EmbedError::Input(why)
                    | EmbedError::CheckInput(why)
                    | EmbedError::Rejected(why) => State::Rejected(why.clone()),
                };
                c.db.state(g.id, state)
            }
        })
    }

    fn embed(&self, g: &Generation, text: &str) -> Result<Vector, EmbedError> {
        if let State::Building(Some(wait)) = &g.state
            && cooling_down(wait)
        {
            return Err(EmbedError::Waiting(wait.clone()));
        }
        self.provider.embed(&self.config, &g.space, text)
    }
    fn index(&self, g: &Generation, p: &FileProjection) -> DomainResult<()> {
        if let State::Rejected(reason) = &g.state {
            return Err(unavailable(reason));
        }
        let offset = self.catalog.with(|c| {
            if c.current(&p.path)?
                .is_none_or(|h| h.head.revision.as_str() != p.revision)
                || c.db.queue(g.id, &p.path, &p.revision)?
            {
                return Ok(None);
            }
            c.db.chunk_count(g.id, &p.path).map(Some)
        })?;
        let Some(offset) = offset else {
            return Ok(());
        };
        if !p.deleted && p.kind.searchable() && !p.body.trim().is_empty() {
            for (ordinal, text) in chunks(&p.body, g.space.chunk_chars)
                .enumerate()
                .skip(offset)
            {
                let vector = match self.embed(g, text) {
                    Ok(vector) => vector,
                    Err(EmbedError::CheckInput(reason)) => {
                        // Never re-submit a rejected chunk or alter the configured chunking rule.
                        self.control_vector(g)?;
                        return self
                            .catalog
                            .with(|c| c.db.skip(g.id, &p.path, &p.revision, &reason));
                    }
                    Err(EmbedError::Input(reason)) => {
                        return self
                            .catalog
                            .with(|c| c.db.skip(g.id, &p.path, &p.revision, &reason));
                    }
                    Err(error) => {
                        self.record_stop(g, &error)?;
                        return Err(error.domain());
                    }
                };
                let current = self.catalog.with(|c| {
                    if matches!(g.state, State::Building(Some(_))) {
                        c.db.resumed(g.id)?;
                    }
                    c.db.echo(g.id, vector.echoed_model.as_deref())?;
                    c.db.add_chunk(g.id, &p.path, &p.revision, ordinal, &vector.values)
                })?;
                if !current {
                    return Ok(());
                }
            }
            if matches!(g.state, State::Active) {
                self.catalog.with(|c| c.db.active_health(g.id, None))?;
            }
        }
        self.catalog
            .with(|c| c.db.ready(g.id, &p.path, &p.revision))
    }

    fn control_vector(&self, g: &Generation) -> DomainResult<Vector> {
        match self.embed(g, "Semantic retrieval readiness") {
            Ok(v) => Ok(v),
            Err(error) => {
                self.record_stop(g, &error)?;
                Err(error.domain())
            }
        }
    }
    fn probe(&self, g: &Generation) -> DomainResult<()> {
        let vector = self.control_vector(g)?;
        let found = self.catalog.with(|c| {
            c.db.echo(g.id, vector.echoed_model.as_deref())?;
            Ok(!c.db.nearest(g.id, &vector.values, 1)?.items.is_empty()
                || !c.db.has_vectors(g.id)?)
        })?;
        if !found {
            let error =
                EmbedError::Rejected("retrieval probe did not return an indexed revision".into());
            self.record_stop(g, &error)?;
            return Err(error.domain());
        }
        Ok(())
    }
    fn validate(&self) -> DomainResult<bool> {
        let candidate = self.catalog.with(|c| c.prepare_probe())?;
        let Some((g, sequence)) = candidate else {
            return Ok(false);
        };
        let result = self
            .probe(&g)
            .and_then(|_| self.catalog.with(|c| c.activate(g.id, sequence)));
        if result.is_err() {
            self.catalog.with(|c| {
                if c.generations()?
                    .iter()
                    .any(|v| v.id == g.id && matches!(v.state, State::Validating))
                {
                    c.db.state(g.id, State::Building(None))?;
                }
                Ok(())
            })?;
        }
        result
    }

    /// Work always resolves the latest authoritative HEAD, including a purge followed by recreation.
    pub fn sync_path(&self, path: &str) -> DomainResult<bool> {
        let (projection, generations, target) = self
            .catalog
            .with(|c| Ok((c.projection(path)?, c.generations()?, c.target)))?;
        let mut failure = None;
        let mut resume = false;
        for g in generations {
            if matches!(g.state, State::AwaitingReindex) {
                continue;
            }
            if let Some(p) = &projection
                && let Err(e) = self.index(&g, p)
            {
                if g.id == target {
                    failure = Some(e);
                }
                continue;
            }
            if g.id == target && matches!(g.state, State::Building(_) | State::Validating) {
                resume = matches!(g.state, State::Building(Some(_)));
                match self.validate() {
                    Ok(true) => return Ok(false),
                    Ok(false) => {}
                    Err(e) => failure = Some(e),
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        // A normal publish also advances an interrupted build after its provider/budget recovers.
        if resume {
            self.reconcile(2)?;
        }
        Ok(resume)
    }
    pub fn retry(
        &self,
        intent: brains_domain::semantic_status::ReindexIntent,
    ) -> DomainResult<bool> {
        let target = self
            .catalog
            .with(|c| Ok(c.generations()?.into_iter().find(|g| g.id == c.target)))?;
        let Some(g) = target else {
            return Ok(false);
        };
        if matches!(g.state, State::AwaitingReindex)
            && intent != brains_domain::semantic_status::ReindexIntent::Requested
        {
            return Ok(false);
        }
        let reset = matches!(g.state, State::Rejected(_) | State::AwaitingReindex);
        if reset {
            self.catalog
                .with(|c| c.db.state(g.id, State::Building(None)))?;
        }
        if matches!(g.state, State::Active) {
            if g.active_health.is_some()
                && self
                    .catalog
                    .with(|c| Ok(c.db.pending(g.id, 1)?.is_empty()))?
                && self.probe(&g).is_ok()
            {
                self.catalog.with(|c| c.db.active_health(g.id, None))?;
            }
        } else if let Err(error) = self.validate() {
            // The typed stop is already durable. Let reindex repair the lexical index and report the target separately.
            let recorded = self.catalog.with(|c| {
                Ok(c.generations()?.iter().any(|v| {
                    v.id == g.id && matches!(v.state, State::Building(Some(_)) | State::Rejected(_))
                }))
            })?;
            if !recorded {
                return Err(error);
            }
        }
        Ok(reset)
    }
    pub fn reconcile(&self, limit: usize) -> DomainResult<usize> {
        let (generations, target) = self.catalog.with(|c| Ok((c.generations()?, c.target)))?;
        let mut count = 0;
        for g in generations {
            if matches!(g.state, State::Rejected(_) | State::AwaitingReindex) {
                continue;
            }
            let paths = self.catalog.with(|c| c.db.pending(g.id, limit - count))?;
            for path in paths {
                if let Some(p) = self.catalog.with(|c| c.projection(&path))? {
                    self.index(&g, &p)?;
                }
                count += 1;
            }
            if g.id == target && !matches!(g.state, State::Active) && self.validate()? {
                break;
            }
            if count == limit {
                break;
            }
        }
        Ok(count)
    }

    pub fn query(&self, text: &str, limit: usize) -> DomainResult<SemanticCandidates> {
        let g = self.catalog.with(|c| {
            c.generations()?
                .into_iter()
                .find(|g| matches!(g.state, State::Active))
                .ok_or_else(|| unavailable("semantic generation is not retrieval-ready"))
        })?;
        let Vector {
            values,
            echoed_model,
        } = match self.provider.embed(&self.config, &g.space, text) {
            Ok(v) => v,
            Err(error) => {
                self.record_stop(&g, &error)?;
                return Err(error.domain());
            }
        };
        self.catalog.with(|c| {
            if !c
                .generations()?
                .into_iter()
                .any(|current| current.id == g.id && matches!(current.state, State::Active))
            {
                return Err(unavailable("serving generation changed during query"));
            }
            let sequence = c.heads.sequence();
            c.register_changes()?;
            let mut candidates = c.db.nearest(g.id, &values, limit)?;
            candidates.complete &= c.heads.if_unchanged(sequence, || Ok(()))?.is_some();
            c.db.echo(g.id, echoed_model.as_deref())?;
            c.db.active_health(g.id, None)?;
            Ok(candidates)
        })
    }
}
