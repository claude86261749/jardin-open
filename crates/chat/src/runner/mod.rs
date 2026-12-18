//! Runs queued answers through a pool of site tabs, one at a time.
//!
//! The sites fail in many transient ways: "model unavailable", rate limits, dropped streams,
//! reloaded, unloaded or signed-out tabs, an extension that reconnects. Every attempt is
//! therefore built to be repeatable from stored state:
//!
//! - The message to answer, its chat's history and settings all come from the database, so any
//!   attempt can start over in a fresh Temporary chat.
//! - Tabs are only a cache ([`pool`]). Each holds one chat's Temporary conversation. A chat still
//!   hot in a tab is continued there; otherwise the least recently used tab gets a new chat and
//!   the saved history is replayed as one transcript message ([`compose`]).
//! - A run is started and then polled ([`answer`]). Each poll is a short command, so a dropped
//!   connection, a page reload or a hung run is noticed within seconds.
//! - Function calls are answered by the server between polls ([`calls`]): read from the page, run
//!   here, and the results typed in as the function response, until the model answers.
//! - Failures are classified ([`attempt`], [`crate::limits`]). Transient ones are retried with
//!   exponential backoff and jitter, with a cooldown of the site that failed, so a struggling
//!   site isn't hammered while the other keeps running; after repeated failures that tab is
//!   reloaded before its next run. A missing tab or extension waits without using up tries;
//!   settings a site refuses fail at once; a usage limit waits for its reset.
//!
//! The parts: [`scheduler`] (the loop: what runs next), [`pool`] (the tabs), [`attempt`] (one
//! try of one message, and what a failure means), [`answer`] (waiting for the answer and reading
//! it), [`calls`] (the function loop), [`repair`] (answers taken cut off), [`outputs`] (files
//! answers write, generated images, page dumps), [`usage`] (usage pages), [`scan`] (reading
//! run settings, probing, focusing a tab).
//!
//! Concurrency: one thing drives the sites at a time ([`Runner::busy`]: a run, a scan, a
//! probe, a repair). State the routes read (tabs, status, limits) sits behind short-lived
//! mutexes that are never held across an `await`.

pub mod answer;
pub mod attempt;
pub mod calls;
pub mod compose;
pub mod outputs;
pub mod pool;
pub mod repair;
pub mod scan;
pub mod scheduler;
pub mod usage;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use jardin_core::functions::FunctionHost;
use jardin_core::time::Clock;
use serde_json::{Map, Value, json};
use tokio::sync::Notify;

use crate::accounts::{active_account, chat_accounts};
use crate::extension::{Extension, RunError, RunResult};
use crate::limits::UsageLimits;
use crate::provider::{Provider, Providers};
use crate::settings::RunnerSettings;
use crate::store::ChatStore;
use crate::tasks::Tasks;
use crate::ui::{Live, Ui};
use crate::util::Random;

pub use pool::{Slot, SlotRef};

/// How a site is doing: failures in a row and the cooldown after the last one. Kept per site,
/// so a failing Gemini app never holds up AI Studio.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Health {
    pub failures_in_row: u32,
    pub not_before: f64,
}

/// What the runner is doing, as the status pill shows it.
#[derive(Debug, Default)]
pub(crate) struct RunState {
    pub state: String,
    pub detail: String,
    pub current: Option<String>,
    pub current_tab: Option<i64>,
    pub cancel_requested: HashSet<String>,
    pub last_refresh: f64,
    pub last_scan_try: f64,
    pub run_times_seen: bool,
}

/// Everything the runner needs, handed in by the app.
pub struct Deps {
    pub store: ChatStore,
    pub extension: Arc<dyn Extension>,
    pub ui: Ui,
    pub live: Arc<Live>,
    pub functions: Arc<dyn FunctionHost>,
    pub providers: Providers,
    pub clock: Arc<dyn Clock>,
    pub random: Arc<dyn Random>,
    pub tasks: Tasks,
    /// Where page dumps go (`<data>/debug`).
    pub debug_dir: PathBuf,
}

pub struct Runner {
    pub(crate) store: ChatStore,
    pub(crate) ext: Arc<dyn Extension>,
    pub(crate) ui: Ui,
    pub(crate) live: Arc<Live>,
    pub(crate) functions: Arc<dyn FunctionHost>,
    pub(crate) providers: Providers,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) random: Arc<dyn Random>,
    pub(crate) tasks: Tasks,
    pub(crate) debug_dir: PathBuf,
    pub(crate) pool: pool::Pool,
    /// One thing drives the sites at a time.
    pub(crate) busy: tokio::sync::Mutex<()>,
    pub(crate) wake: Notify,
    pub(crate) run: Mutex<RunState>,
    pub(crate) health: Mutex<HashMap<String, Health>>,
    pub(crate) limits: Mutex<UsageLimits>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Runner {
    pub fn new(d: Deps) -> Arc<Self> {
        let pool_id = d
            .store
            .kv("pool_id")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        let _ = d.store.kv_set("pool_id", &pool_id);
        let limits = d
            .store
            .kv("limits")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let run_times_seen = jardin_core::json::truthy(d.store.kv("run_times_seen").as_ref());
        Arc::new(Self {
            pool: pool::Pool::new(pool_id),
            busy: tokio::sync::Mutex::new(()),
            wake: Notify::new(),
            run: Mutex::new(RunState {
                state: "starting".into(),
                run_times_seen,
                ..Default::default()
            }),
            health: Mutex::new(HashMap::new()),
            limits: Mutex::new(limits),
            store: d.store,
            ext: d.extension,
            ui: d.ui,
            live: d.live,
            functions: d.functions,
            providers: d.providers,
            clock: d.clock,
            random: d.random,
            tasks: d.tasks,
            debug_dir: d.debug_dir,
        })
    }

    pub(crate) fn now(&self) -> f64 {
        self.clock.now()
    }

    pub(crate) async fn sleep(&self, secs: f64) {
        self.clock
            .sleep(std::time::Duration::from_secs_f64(secs.max(0.0)))
            .await
    }

    pub(crate) fn run_state(&self) -> MutexGuard<'_, RunState> {
        lock(&self.run)
    }

    // ------------------------------------------------------------ settings & status

    pub fn config(&self) -> RunnerSettings {
        RunnerSettings::from_stored(self.store.kv("runner").as_ref())
    }

    pub(crate) fn provider(&self, id: &str) -> Arc<dyn Provider> {
        self.providers.get(id).clone()
    }

    /// The usage limits of the account chats run on now (or account `n`), by site.
    pub fn active_limits(&self, cfg: &RunnerSettings, n: Option<i64>) -> Map<String, Value> {
        lock(&self.limits).active(&self.providers.ids(), cfg, n, self.now())
    }

    pub(crate) fn limit_until(&self, provider: &str, cfg: &RunnerSettings) -> Option<f64> {
        lock(&self.limits).until(&UsageLimits::key(provider, cfg, None))
    }

    /// Records (or with None clears) a site's usage limit for the account chats run on now.
    pub fn set_limit(
        &self,
        provider: &str,
        until: Option<f64>,
        reason: &str,
        cfg: &RunnerSettings,
    ) {
        let key = UsageLimits::key(provider, cfg, None);
        let now = self.now();
        if let Some(u) = until.filter(|u| *u > now) {
            tracing::warn!(
                "{key} usage limit reached; waiting until {}",
                crate::util::local_format(u, "%Y-%m-%d %H:%M:%S")
            );
        }
        let snapshot = {
            let mut l = lock(&self.limits);
            l.set(key, until, reason, now);
            l.clone()
        };
        if let Err(e) = self.store.kv_set("limits", &snapshot) {
            tracing::error!("couldn't save the usage limits: {e:#}");
        }
    }

    /// Where a site's usage page reading is kept (per account, as its limits).
    pub fn usage_key(&self, provider: &str, cfg: &RunnerSettings, n: Option<i64>) -> String {
        format!("usage:{}", UsageLimits::key(provider, cfg, n))
    }

    /// The usage page readings, by site.
    pub fn usage_now(&self, cfg: &RunnerSettings) -> Value {
        let mut out = Map::new();
        for p in self
            .providers
            .all()
            .iter()
            .filter(|p| p.features().usage_page)
        {
            out.insert(
                p.id().into(),
                self.store
                    .kv(&self.usage_key(p.id(), cfg, None))
                    .unwrap_or(Value::Null),
            );
        }
        Value::Object(out)
    }

    /// The Google accounts for chats, which one they run on, and each one's limits now.
    pub fn accounts_status(&self, cfg: &RunnerSettings) -> Vec<Value> {
        let active = active_account(cfg);
        let usage_site = self
            .providers
            .all()
            .iter()
            .find(|p| p.features().usage_page)
            .map(|p| p.id());
        chat_accounts(cfg)
            .into_iter()
            .map(|a| {
                let usage = usage_site.and_then(|p| self.store.kv(&self.usage_key(p, cfg, Some(a.n)))).unwrap_or(Value::Null);
                json!({"n": a.n, "label": a.label, "active": active.as_ref().is_some_and(|x| x.n == a.n),
                       "limits": self.active_limits(cfg, Some(a.n)), "usage": usage})
            })
            .collect()
    }

    /// Each site's cooldown after a failure, while it lasts.
    pub fn cooldowns(&self) -> Map<String, Value> {
        let now = self.now();
        lock(&self.health)
            .iter()
            .filter(|(_, h)| h.not_before > now)
            .map(|(p, h)| (p.clone(), json!(h.not_before)))
            .collect()
    }

    pub fn health(&self) -> HashMap<String, Health> {
        lock(&self.health).clone()
    }

    pub(crate) fn with_health<R>(&self, provider: &str, f: impl FnOnce(&mut Health) -> R) -> R {
        f(lock(&self.health).entry(provider.to_string()).or_default())
    }

    /// The status pill: the extension, the runner's state, limits, accounts, tabs, the queue.
    pub fn status(&self) -> Value {
        let cfg = self.config();
        let (state, detail, current, current_tab) = {
            let r = self.run_state();
            (
                r.state.clone(),
                r.detail.clone(),
                r.current.clone(),
                r.current_tab,
            )
        };
        let not_before = lock(&self.health)
            .values()
            .map(|h| h.not_before)
            .fold(0.0, f64::max);
        json!({
            "bridge": self.ext.connected(),
            "state": state,
            "detail": detail,
            "limits": self.active_limits(&cfg, None),
            "usage": self.usage_now(&cfg),
            "account": active_account(&cfg).map(|a| a.to_json()),
            "accounts": self.accounts_status(&cfg),
            "current": current,
            "current_tab": current_tab,
            "tabs": self.pool.public(),
            "queue": self.store.queue_counts().unwrap_or_default(),
            "paused": cfg.paused,
            "not_before": not_before,
            "cooldowns": self.cooldowns(),
        })
    }

    pub(crate) fn set_state(&self, state: &str, detail: &str) {
        let changed = {
            let mut r = self.run_state();
            if r.state != state || r.detail != detail {
                r.state = state.into();
                r.detail = detail.into();
                true
            } else {
                false
            }
        };
        if changed {
            self.push_status();
        }
    }

    pub(crate) fn push_status(&self) {
        self.ui.status(self.status());
    }

    /// Wakes the loop: something changed (a message, the extension, a setting).
    pub fn poke(&self) {
        self.wake.notify_one();
    }

    /// Makes the next loop look at the tabs again.
    pub fn refresh_soon(&self) {
        self.run_state().last_refresh = 0.0;
        self.poke();
    }

    /// The answer the runner works on now.
    pub fn current(&self) -> Option<String> {
        self.run_state().current.clone()
    }

    /// Asks the run of one of these messages, if it is the current one, to stop.
    pub fn cancel_if_running(&self, ids: &[String]) {
        let mut r = self.run_state();
        if let Some(c) = r.current.clone().filter(|c| ids.contains(c)) {
            r.cancel_requested.insert(c);
        }
    }

    pub(crate) fn cancel_requested(&self, mid: &str) -> bool {
        self.run_state().cancel_requested.contains(mid)
    }

    /// Chats hot in a tab, with the tab.
    pub fn hot_chats(&self) -> Map<String, Value> {
        self.pool.hot_chats()
    }

    /// The window the pool's tabs are in (for Colab, which opens its tab there too).
    pub fn window_id(&self) -> Option<i64> {
        self.pool.window_id()
    }

    // ------------------------------------------------------------ commands

    pub(crate) async fn cmd(
        &self,
        action: &str,
        args: Value,
        timeout: f64,
        tab: Option<i64>,
    ) -> RunResult<Value> {
        let args = if args.is_null() { json!({}) } else { args };
        self.ext
            .command(action, args, tab, timeout)
            .await
            .map_err(RunError::from)
    }

    pub(crate) async fn try_stop(&self, tab: i64) {
        let _ = self.cmd("stop", Value::Null, 15.0, Some(tab)).await;
    }
}

#[cfg(test)]
mod tests;
