//! The loop: what runs next.
//!
//! The runner wakes when poked (a new message, the extension, a setting) or every second, and
//! takes the next answer the store offers ([`crate::store::ChatStore::runnable`]: your chats
//! before batches, oldest first, one at a time per chat), skipping sites that are cooling down
//! after a failure: a struggling Gemini app holds up only Gemini chats. Idle, it keeps the pool
//! in line with Firefox and reads a site's run settings once a tab of it is ready.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;

use super::Runner;
use crate::tasks::panic_text;

impl Runner {
    /// Runs the queue until the task is dropped.
    pub async fn run_forever(self: Arc<Self>) {
        match self.store.recover_interrupted() {
            Ok(ids) => {
                for id in ids {
                    self.ui
                        .message(self.store.message(&id).ok().flatten().as_ref());
                }
            }
            Err(e) => tracing::error!("couldn't put interrupted runs back in the queue: {e:#}"),
        }
        loop {
            // Real time, not the injected clock: this is how often the loop looks, not a wait
            // anything depends on.
            let _ = tokio::time::timeout(Duration::from_secs(1), self.wake.notified()).await;
            match AssertUnwindSafe(self.tick()).catch_unwind().await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::error!("runner tick failed: {e:#}");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(p) => {
                    tracing::error!("runner tick panicked: {}", panic_text(&*p));
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }

    /// One look at the queue: runs the next answer, if there is one to run now.
    pub async fn tick(self: &Arc<Self>) -> anyhow::Result<()> {
        let cfg = self.config();
        if !self.ext.connected() {
            self.set_state("offline", "Waiting for the Firefox extension to connect");
            return Ok(());
        }
        if cfg.paused {
            self.set_state("paused", "Queue paused");
            self.maybe_refresh().await;
            return Ok(());
        }
        let t = self.now();
        let health = self.health();
        let site_of =
            |provider: Option<&str>| self.providers.get(provider.unwrap_or("")).id().to_string();
        let cooling = |site: &str| health.get(site).is_some_and(|h| h.not_before > t);
        let next = self
            .store
            .runnable(t, |r| !cooling(&site_of(r.provider.as_deref())))?;
        let Some(next) = next else {
            match self.store.runnable(t, |_| true)? {
                Some(blocked) => {
                    // Everything that could run waits for its site's cooldown.
                    let site = site_of(blocked.provider.as_deref());
                    let until = health.get(&site).map_or(t, |h| h.not_before);
                    self.set_state(
                        "cooldown",
                        &format!("Waiting {}s after a failure", (until - t) as i64 + 1),
                    );
                }
                None => self.idle().await,
            }
            return Ok(());
        };
        self.process(next.message, cfg).await;
        self.poke();
        Ok(())
    }

    async fn idle(self: &Arc<Self>) {
        match self.store.next_wakeup().ok().flatten() {
            Some(next) => {
                let secs = ((next - self.now()) as i64 + 1).max(1);
                self.set_state("waiting", &format!("Next retry in {secs}s"));
            }
            None => self.set_state("idle", ""),
        }
        self.maybe_refresh().await;
        for p in self.providers.all().to_vec() {
            let scanned = self
                .store
                .kv(&p.caps_key())
                .is_some_and(|c| jardin_core::json::truthy(Some(&c)));
            let ready = self
                .pool
                .of(p.id())
                .iter()
                .any(|s| super::pool::lk(s).ready);
            let due = self.now() - self.run_state().last_scan_try > 120.0;
            if !scanned && ready && due {
                self.run_state().last_scan_try = self.now();
                if let Err(e) = self.scan(None, true, p.id()).await {
                    tracing::warn!("first settings scan of {} failed: {}", p.id(), e.message);
                }
            }
        }
    }

    /// Looks at the tabs again, at most every 5 s, and only while nothing drives them.
    pub(crate) async fn maybe_refresh(&self) {
        let due = self.now() - self.run_state().last_refresh > 5.0;
        if !due {
            return;
        }
        // Not while a run, scan or repair drives the tabs; nor does it hold them up.
        if self.busy.try_lock().is_err() {
            return;
        }
        self.run_state().last_refresh = self.now();
        let _ = self.refresh_pool().await;
        self.push_status();
    }
}
