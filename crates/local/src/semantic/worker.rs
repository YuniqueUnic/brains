//! Blocking HTTP clients are constructed, used and dropped on their own native threads.
use super::provider::unavailable;
use brains_domain::DomainResult;
use futures::{channel::oneshot, future::BoxFuture};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

type Job<T> = Box<dyn FnOnce(&T) + Send>;
pub struct Worker<T> {
    sender: mpsc::Sender<Job<T>>,
    single: Option<Arc<AtomicBool>>,
}

impl<T: Send + 'static> Worker<T> {
    pub fn start(
        name: &str,
        single: bool,
        init: impl FnOnce() -> DomainResult<T> + Send + 'static,
    ) -> DomainResult<Self> {
        let (sender, jobs) = mpsc::channel::<Job<T>>();
        let (ready, started) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name(name.into())
            .spawn(move || match init() {
                Ok(state) => {
                    if ready.send(Ok(())).is_ok() {
                        for job in jobs {
                            job(&state);
                        }
                    }
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|_| unavailable("cannot start native semantic worker"))?;
        started
            .recv()
            .map_err(|_| unavailable("native semantic worker stopped"))??;
        Ok(Self {
            sender,
            single: single.then(|| Arc::new(AtomicBool::new(false))),
        })
    }
    pub fn call<R: Send + 'static>(
        &self,
        action: impl FnOnce(&T) -> DomainResult<R> + Send + 'static,
    ) -> BoxFuture<'static, DomainResult<R>> {
        let (out, reply) = oneshot::channel();
        let busy = self.single.clone();
        if busy
            .as_ref()
            .is_some_and(|b| b.swap(true, Ordering::AcqRel))
        {
            return Box::pin(async { Err(unavailable("semantic query worker is busy")) });
        }
        let sent = self.sender.send(Box::new(move |state| {
            let value = action(state);
            if let Some(busy) = busy {
                busy.store(false, Ordering::Release);
            }
            let _ = out.send(value);
        }));
        Box::pin(async move {
            sent.map_err(|_| unavailable("native semantic worker stopped"))?;
            reply
                .await
                .map_err(|_| unavailable("native semantic worker stopped"))?
        })
    }
    pub fn notify(&self, action: impl FnOnce(&T) + Send + 'static) -> DomainResult<()> {
        self.sender
            .send(Box::new(action))
            .map_err(|_| unavailable("native semantic worker stopped"))
    }
    /// Capability reads are synchronous even inside an async runtime. Only local catalog work runs here.
    pub fn read<R: Send + 'static>(
        &self,
        action: impl FnOnce(&T) -> DomainResult<R> + Send + 'static,
    ) -> DomainResult<R> {
        let (out, reply) = mpsc::sync_channel(1);
        self.sender
            .send(Box::new(move |state| {
                let _ = out.send(action(state));
            }))
            .map_err(|_| unavailable("native semantic catalog stopped"))?;
        reply
            .recv()
            .map_err(|_| unavailable("native semantic catalog stopped"))?
    }
}
