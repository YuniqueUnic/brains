//! Optional per-vault native semantic retrieval, shared by standalone bsx and brains-server.
mod catalog;
mod config;
mod engine;
mod provider;
mod store;
mod worker;

use brains_adapter_fs::FsStore;
use brains_domain::{Capabilities, DomainResult, SemanticCapability, retrieval::RankingPolicy};
use brains_ports::{
    FileProjection,
    semantic::{SemanticCandidates, SemanticRetriever, SemanticWork},
};
use catalog::{Access, Catalog};
use engine::Engine;
use futures::future::BoxFuture;
use provider::{Admission, Provider, unavailable};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use worker::Worker;

/// Prepare a fresh semantic catalog for opaque settings copied during native migration.
pub fn pause_migrated_semantic(vault_dir: &std::path::Path) -> DomainResult<()> {
    store::Store::open(&vault_dir.join("semantic.turso.db"))?.await_reindex()
}

struct NativeSemantic {
    ranking: RankingPolicy,
    service: DomainResult<Service>,
}

struct Service {
    admission: Arc<Admission>,
    config: Arc<config::Config>,
    registrar: Worker<Access>,
    index: Worker<Engine>,
    recovering: Arc<AtomicBool>,
    queries: Worker<Engine>,
    // Workers upgrade a weak reference for local operations and release it before remote I/O.
    _catalog: Arc<Mutex<Catalog>>,
}

pub(super) fn mount(fs: &FsStore) -> Option<Arc<dyn SemanticRetriever>> {
    let bytes = match std::fs::read(fs.vault_dir().join("semantic.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        data => data.map_err(|_| unavailable("cannot read vault semantic configuration")),
    };
    Some(Arc::new(NativeSemantic {
        ranking: RankingPolicy::default(),
        service: bytes.and_then(|b| Service::open(fs, &b)),
    }))
}
impl Service {
    fn open(fs: &FsStore, bytes: &[u8]) -> DomainResult<Self> {
        let mut config: config::Config = serde_json::from_slice(bytes).map_err(|e| {
            unavailable(&format!(
                "invalid semantic.json at line {} column {}",
                e.line(),
                e.column()
            ))
        })?;
        let space = config.validate()?;
        let config = Arc::new(config);
        let admission = Arc::new(Admission::new(fs.vault_dir().join("semantic-usage.json")));
        let fs = fs.clone();
        let (out, opened) = std::sync::mpsc::sync_channel(1);
        let registrar = Worker::start("brains-semantic-catalog", false, move || {
            let catalog = Arc::new(Mutex::new(Catalog::open(fs, &space)?));
            let access = Access(Arc::downgrade(&catalog));
            out.send(catalog)
                .map_err(|_| unavailable("native vault closed during startup"))?;
            Ok(access)
        })?;
        let catalog = opened
            .recv()
            .map_err(|_| unavailable("native semantic catalog stopped"))?;
        let lane = |name, single, timeout| {
            let access = Access(Arc::downgrade(&catalog));
            let admission = admission.clone();
            let config = config.clone();
            Worker::start(name, single, move || {
                Ok(Engine {
                    catalog: access,
                    provider: Provider::new(admission, timeout)?,
                    config,
                })
            })
        };
        Ok(Self {
            index: lane("brains-semantic-index", false, Duration::from_secs(30))?,
            queries: lane("brains-semantic-query", true, Duration::from_secs(1))?,
            _catalog: catalog,
            recovering: Arc::default(),
            registrar,
            config,
            admission,
        })
    }
    fn sync_path(&self, path: String) -> BoxFuture<'_, DomainResult<()>> {
        Box::pin(async move {
            // Commit the pending revision before it can wait behind a remote model call.
            self.registrar.call(|a| a.with(|_| Ok(()))).await?;
            let resumed = self.index.call(move |e| e.sync_path(&path)).await?;
            if resumed && !self.recovering.swap(true, Ordering::AcqRel) {
                let recovering = self.recovering.clone();
                self.index.notify(move |e| {
                    // Drain the interrupted batch on the index thread. New HEADs can still register;
                    // a short-lived standalone process recovers its pending revisions on next open.
                    loop {
                        match e.reconcile(16) {
                            Ok(16) => continue,
                            Ok(_) => break,
                            Err(error) => {
                                tracing::debug!(%error, "native semantic recovery paused");
                                break;
                            }
                        }
                    }
                    recovering.store(false, Ordering::Release);
                })?;
            }
            Ok(())
        })
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        // Stop new debits. In-flight clients terminate on their own threads without owning vault storage.
        self.admission.close();
    }
}

impl NativeSemantic {
    fn sync_path(&self, path: &str) -> BoxFuture<'_, DomainResult<()>> {
        match &self.service {
            Ok(s) => s.sync_path(path.to_owned()),
            Err(e) => Box::pin(std::future::ready(Err(e.clone()))),
        }
    }
}

impl SemanticRetriever for NativeSemantic {
    fn capability(&self) -> SemanticCapability {
        let value = self.service.as_ref().map_err(Clone::clone).and_then(|s| {
            let (mut cap, serving) = s.registrar.read(|a| a.with(|c| c.capability()))?;
            if let Some(space) = serving
                && let Err(error) = s.admission.allowed(&s.config, &space)
            {
                cap.unavailable_reason = Some(error.domain().to_string());
            }
            Ok(cap)
        });
        value.unwrap_or_else(|e| {
            let mut cap = Capabilities::semantic_unavailable(&e.to_string());
            cap.accepted_inputs = Some(vec!["text".into()]);
            cap
        })
    }
    fn ranking(&self) -> &RankingPolicy {
        &self.ranking
    }
    fn publish<'a>(&'a self, projection: &'a FileProjection) -> BoxFuture<'a, DomainResult<()>> {
        self.sync_path(&projection.path)
    }
    fn remove<'a>(
        &'a self,
        path: &'a str,
        _revision: Option<&'a str>,
    ) -> BoxFuture<'a, DomainResult<()>> {
        self.sync_path(path)
    }
    fn query<'a>(&'a self, text: &'a str) -> BoxFuture<'a, DomainResult<SemanticCandidates>> {
        let text = text.to_owned();
        let limit = self.ranking.candidate_limit;
        match &self.service {
            Ok(s) => s.queries.call(move |e| e.query(&text, limit)),
            Err(e) => Box::pin(std::future::ready(Err(e.clone()))),
        }
    }
    fn skipped_revisions(
        &self,
        limit: usize,
    ) -> BoxFuture<'_, DomainResult<Vec<brains_ports::semantic::SkippedRevision>>> {
        let Ok(service) = &self.service else {
            return Box::pin(std::future::ready(Ok(Vec::new())));
        };
        service.registrar.call(move |a| {
            a.with(|c| {
                let mut rows = Vec::new();
                for g in c.generations()? {
                    rows.extend(c.db.skipped(&g, limit - rows.len())?);
                    if rows.len() == limit {
                        break;
                    }
                }
                Ok(rows)
            })
        })
    }
    fn retry_failed(
        &self,
        _limit: usize,
        intent: brains_domain::semantic_status::ReindexIntent,
    ) -> BoxFuture<'_, DomainResult<usize>> {
        match &self.service {
            Ok(s) => s.index.call(move |e| e.retry(intent).map(usize::from)),
            // Lexical reindex still runs. The individual semantic submissions report the failure.
            Err(_) => Box::pin(std::future::ready(Ok(0))),
        }
    }
    fn background_work(&self) -> SemanticWork {
        SemanticWork::All
    }
    fn reconcile(&self, work: SemanticWork, limit: usize) -> BoxFuture<'_, DomainResult<usize>> {
        if limit == 0 || matches!(work, SemanticWork::Deletions) {
            return Box::pin(std::future::ready(Ok(0)));
        }
        match &self.service {
            Ok(s) => s.index.call(move |e| e.reconcile(limit)),
            Err(e) => Box::pin(std::future::ready(Err(e.clone()))),
        }
    }
}
