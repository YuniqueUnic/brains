//! Optional per-vault native semantic retrieval, shared by standalone bsx and brains-server.
mod config;
mod engine;
mod provider;
mod store;

use brains_adapter_fs::FsStore;
use brains_domain::{Capabilities, DomainResult, SemanticCapability, retrieval::RankingPolicy};
use brains_ports::{
    FileProjection,
    semantic::{SemanticCandidates, SemanticRetriever, SemanticWork},
};
use futures::{channel::oneshot, future::BoxFuture};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, RwLock, mpsc},
    thread,
};

type Report = (SemanticCapability, Option<config::Space>);
type Job = Box<dyn FnOnce(&engine::Engine) + Send>;
struct NativeSemantic {
    ranking: RankingPolicy,
    worker: Result<mpsc::SyncSender<Job>, String>,
    thread: Option<thread::JoinHandle<()>>,
    // Observational snapshot for synchronous capabilities; queries and promotion always read the database.
    report: Arc<RwLock<Report>>,
    policy: Option<(Arc<config::Config>, PathBuf)>,
}

pub(super) fn mount(fs: &FsStore) -> Option<Arc<dyn SemanticRetriever>> {
    let data = match std::fs::read(fs.vault_dir().join("semantic.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        other => other,
    };
    let report = Arc::new(RwLock::new((
        Capabilities::semantic_unavailable("native semantic initialization pending"),
        None,
    )));
    let mut policy = None;
    let mut thread = None;
    let worker: Result<mpsc::SyncSender<Job>, String> = (|| {
        let bytes = data.map_err(|_| "cannot read vault semantic configuration".to_owned())?;
        let mut config: config::Config = serde_json::from_slice(&bytes).map_err(|e| {
            format!(
                "invalid semantic.json at line {} column {}",
                e.line(),
                e.column()
            )
        })?;
        let space = config.validate().map_err(|e| e.to_string())?;
        let config = Arc::new(config);
        policy = Some((config.clone(), fs.vault_dir().join("semantic-usage.json")));
        let (send, receive) = mpsc::sync_channel::<Job>(32);
        let (ready, started) = mpsc::sync_channel(1);
        let fs = fs.clone();
        let first_report = report.clone();
        thread = Some(
            thread::Builder::new()
                .name("brains-native-embeddings".into())
                .spawn(move || match engine::Engine::open(fs, config, space) {
                    Ok(engine) => {
                        *first_report.write().expect("semantic report lock") =
                            engine.capability().unwrap_or_else(|e| {
                                (Capabilities::semantic_unavailable(&e.to_string()), None)
                            });
                        if ready.send(Ok(())).is_ok() {
                            for job in receive {
                                job(&engine);
                            }
                        }
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e.to_string()));
                    }
                })
                .map_err(|_| "cannot start native embedding worker".to_owned())?,
        );
        started
            .recv()
            .map_err(|_| "native embedding worker stopped".to_owned())??;
        Ok(send)
    })();
    if let Err(reason) = &worker {
        let mut failed = Capabilities::semantic_unavailable(reason);
        failed.accepted_inputs = Some(vec!["text".into()]);
        *report.write().expect("semantic report lock") = (failed, None);
    }
    Some(Arc::new(NativeSemantic {
        ranking: RankingPolicy::default(),
        policy,
        worker,
        thread,
        report,
    }))
}

impl Drop for NativeSemantic {
    fn drop(&mut self) {
        drop(std::mem::replace(
            &mut self.worker,
            Err("native semantic worker closed".into()),
        ));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl NativeSemantic {
    fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&engine::Engine) -> DomainResult<T> + Send + 'static,
    ) -> BoxFuture<'_, DomainResult<T>> {
        let (out, reply) = oneshot::channel();
        let snapshot = self.report.clone();
        let job: Job = Box::new(move |engine| {
            let result = action(engine);
            let health = engine
                .capability()
                .unwrap_or_else(|e| (Capabilities::semantic_unavailable(&e.to_string()), None));
            *snapshot.write().expect("semantic report lock") = health;
            let _ = out.send(result);
        });
        let sent = self
            .worker
            .as_ref()
            .map_err(|e| provider::unavailable(e))
            .and_then(|w| {
                w.try_send(job).map_err(|e| match e {
                    mpsc::TrySendError::Full(_) => {
                        provider::unavailable("native embedding queue is full")
                    }
                    mpsc::TrySendError::Disconnected(_) => {
                        provider::unavailable("native embedding worker stopped")
                    }
                })
            });
        Box::pin(async move {
            sent?;
            reply
                .await
                .map_err(|_| provider::unavailable("native embedding worker stopped"))?
        })
    }
}
impl SemanticRetriever for NativeSemantic {
    fn capability(&self) -> SemanticCapability {
        let (mut report, active) = self.report.read().expect("semantic report lock").clone();
        if let (Some((config, ledger)), Some(space)) = (&self.policy, &active)
            && let Err(error) = provider::Provider::allowed(ledger, config, space)
        {
            report.unavailable_reason = Some(error.to_string());
        }
        report
    }
    fn ranking(&self) -> &RankingPolicy {
        &self.ranking
    }
    fn publish<'a>(&'a self, p: &'a FileProjection) -> BoxFuture<'a, DomainResult<()>> {
        let p = p.clone();
        self.call(move |e| e.publish(&p))
    }
    fn remove<'a>(
        &'a self,
        path: &'a str,
        revision: Option<&'a str>,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let path = path.to_owned();
        let revision = revision.map(str::to_owned);
        self.call(move |e| e.remove(&path, revision.as_deref()))
    }
    fn query<'a>(&'a self, text: &'a str) -> BoxFuture<'a, DomainResult<SemanticCandidates>> {
        let text = text.to_owned();
        let limit = self.ranking.candidate_limit;
        self.call(move |e| e.query(&text, limit))
    }
    fn retry_failed(&self, _limit: usize) -> BoxFuture<'_, DomainResult<usize>> {
        if self.worker.is_err() {
            // Lexical reindex must still run. Each submitted semantic path reports its own failure.
            return Box::pin(async { Ok(0) });
        }
        self.call(engine::Engine::retry)
    }
    fn background_work(&self) -> SemanticWork {
        SemanticWork::All
    }
    fn reconcile(&self, work: SemanticWork, limit: usize) -> BoxFuture<'_, DomainResult<usize>> {
        if limit == 0 || matches!(work, SemanticWork::Deletions) {
            return Box::pin(async { Ok(0) });
        }
        self.call(move |e| e.reconcile(limit))
    }
    fn states(&self) -> BoxFuture<'_, DomainResult<BTreeMap<String, u64>>> {
        if self.worker.is_err() {
            return Box::pin(async { Ok(BTreeMap::from([("target_failed".into(), 1)])) });
        }
        self.call(engine::Engine::states)
    }
}
