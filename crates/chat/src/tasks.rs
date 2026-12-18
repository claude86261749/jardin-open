//! Work that goes on in the background (completing an answer from the page a little later,
//! stopping a site at once on Cancel, reading a usage page), kept track of.
//!
//! The Python server started these with `asyncio.create_task` and dropped the handle, so a
//! failure was never seen. Here every one has a name and a handle: an error or a panic is
//! logged with its name, `/api/debug` lists what is running, and all of them stop when the app
//! does.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

struct Tracked {
    name: String,
    since: f64,
    handle: JoinHandle<()>,
}

/// The background tasks of one app.
#[derive(Clone, Default)]
pub struct Tasks {
    inner: Arc<Mutex<Vec<Tracked>>>,
}

/// A panic's message, for the log.
pub fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".into())
}

impl Tasks {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Tracked>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `fut` in the background under `name`. An error or a panic is logged.
    pub fn spawn<F>(&self, name: impl Into<String>, fut: F)
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let name = name.into();
        let label = name.clone();
        let handle = tokio::spawn(async move {
            match AssertUnwindSafe(fut).catch_unwind().await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::error!(task = %label, "background task failed: {e:#}"),
                Err(p) => {
                    tracing::error!(task = %label, "background task panicked: {}", panic_text(&*p))
                }
            }
        });
        let mut list = self.lock();
        list.retain(|t| !t.handle.is_finished());
        list.push(Tracked {
            name,
            since: jardin_core::time::now(),
            handle,
        });
    }

    /// Whether a task of this name is still running.
    pub fn running(&self, name: &str) -> bool {
        self.lock()
            .iter()
            .any(|t| t.name == name && !t.handle.is_finished())
    }

    /// What runs now, for `/api/debug`.
    pub fn list(&self) -> Vec<Value> {
        let now = jardin_core::time::now();
        let mut list = self.lock();
        list.retain(|t| !t.handle.is_finished());
        list.iter()
            .map(|t| {
                json!({"name": t.name, "coro": t.name, "stack": [format!("running for {:.0}s", now - t.since)]})
            })
            .collect()
    }

    /// Stops them all.
    pub fn abort_all(&self) {
        for t in self.lock().drain(..) {
            t.handle.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failures_are_contained_and_listed() {
        let tasks = Tasks::default();
        tasks.spawn("fails", async { anyhow::bail!("on purpose") });
        tasks.spawn("panics", async { panic!("on purpose") });
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tasks.spawn("waits", async move {
            let _ = rx.await;
            Ok(())
        });
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(tasks.running("waits"));
        assert!(!tasks.running("fails") && !tasks.running("panics"));
        assert_eq!(tasks.list().len(), 1);
        drop(tx);
        tasks.abort_all();
        assert!(tasks.list().is_empty());
    }
}
