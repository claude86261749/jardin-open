//! Reading Colab through its own page, on a schedule.
//!
//! The extension opens a Colab tab of its own in the server's window for a check, and closes it
//! again; while a runtime runs, the tab stays open between checks (every 2 minutes then, else
//! every `colab_poll_min`). The account is found by the one each page shows (`?authuser=0, 1,
//! ...`), kept, and checked again on every read. When it can't be found or read (not signed in,
//! the wrong account), it isn't tried again on its own: only on Refresh, or when the account in
//! Settings changes, so no tab opens over and over.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use jardin_core::config::ConfigSource;
use jardin_core::events::UiHub;
use jardin_core::time::{Clock, SystemClock};
use jardin_store::Db;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::bridge::ColabBridge;
use crate::history::{self, Found};
use crate::model::{ColabError, ColabState, EMAIL, ErrorKind, Info, Runtime, Used, number, parse};
use crate::url::{hostname, netloc, query_values};

/// Colab itself (a stand-in in the end-to-end tests: `JARDIN_COLAB_URL`).
pub const DEFAULT_URL: &str = "https://colab.research.google.com";
/// `?authuser=0..9` when looking for the account.
const MAX_ACCOUNTS: i64 = 10;
/// The longest wait for a page (and the extension's script in it) to load.
const PAGE_WAIT: f64 = 45.0;
/// The wait between two tries while the page loads.
const RETRY: Duration = Duration::from_millis(1500);
/// The first check waits this long after the server starts, for the extension to connect.
const STARTUP: Duration = Duration::from_secs(5);
/// How often while a runtime runs, at most.
const RUNNING_POLL: f64 = 120.0;

const NO_ACCOUNT: &str = "Set your Colab account (its email) in Settings › Code";
const OFFLINE: &str = "The Firefox extension isn't connected: Colab is read through it";

/// What changes between checks.
#[derive(Default)]
struct Live {
    /// Our Colab tab, kept while a runtime runs.
    tab: Option<i64>,
    checked_at: Option<f64>,
    account_seen: Option<String>,
    error: Option<ColabError>,
    info: Option<Info>,
    runtimes: Vec<Runtime>,
    /// The account's number, for the account it was found for.
    found: Found,
}

/// The server's window in Firefox, for the tab (the runner knows it).
pub type WindowFn = Arc<dyn Fn() -> Option<i64> + Send + Sync>;

/// Colab's compute units and runtimes (see the crate docs).
pub struct Colab {
    db: Db,
    config: Arc<dyn ConfigSource>,
    ui: UiHub,
    bridge: Arc<dyn ColabBridge>,
    window: WindowFn,
    base: String,
    clock: Arc<dyn Clock>,
    live: Mutex<Live>,
    /// One check (or ending of a runtime) at a time: they share the tab.
    checking: tokio::sync::Mutex<()>,
    /// Set to check now; the loop clears it before each round.
    wake: watch::Sender<bool>,
}

impl Colab {
    pub fn new(
        db: Db,
        config: Arc<dyn ConfigSource>,
        ui: UiHub,
        bridge: Arc<dyn ColabBridge>,
        window: WindowFn,
        base_url: String,
    ) -> Arc<Colab> {
        Self::with_clock(
            db,
            config,
            ui,
            bridge,
            window,
            base_url,
            Arc::new(SystemClock),
        )
    }

    /// [`Colab::new`] on a clock of the caller's (tests).
    pub fn with_clock(
        db: Db,
        config: Arc<dyn ConfigSource>,
        ui: UiHub,
        bridge: Arc<dyn ColabBridge>,
        window: WindowFn,
        base_url: String,
        clock: Arc<dyn Clock>,
    ) -> Arc<Colab> {
        if let Err(e) = history::migrate(&db) {
            tracing::error!("colab: can't make its tables: {e:#}");
        }
        let mut live = Live {
            found: history::load_found(&db),
            ..Live::default()
        };
        // The last check's figures, until the first check now.
        if let Ok(Some((balance, rate))) = history::last_sample(&db) {
            live.info = Some(Info {
                balance,
                rate,
                ..Info::default()
            });
        }
        Arc::new(Colab {
            db,
            config,
            ui,
            bridge,
            window,
            base: base_url.trim_end_matches('/').to_string(),
            clock,
            live: Mutex::new(live),
            checking: tokio::sync::Mutex::new(()),
            wake: watch::channel(false).0,
        })
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The account in Settings › Code (`colab_account`), lowercased.
    pub fn account(&self) -> String {
        let v = self
            .config
            .config()
            .get("colab_account")
            .cloned()
            .unwrap_or(Value::Null);
        let text = if jardin_core::json::truthy(Some(&v)) {
            crate::model::py_str(&v)
        } else {
            String::new()
        };
        text.trim().to_lowercase()
    }

    /// The account's number among those signed in to Google, once found.
    pub fn authuser(&self) -> Option<i64> {
        let account = self.account();
        let live = self.live();
        live.found
            .authuser
            .filter(|_| live.found.account.as_deref() == Some(account.as_str()))
    }

    fn keep_authuser(&self, n: Option<i64>) {
        let found = match n {
            Some(n) => Found {
                account: Some(self.account()),
                authuser: Some(n),
            },
            None => Found::default(),
        };
        if let Err(e) = history::save_found(&self.db, &found) {
            tracing::error!("colab: can't keep the account's number: {e:#}");
        }
        self.live().found = found;
    }

    fn url(&self, n: i64) -> String {
        format!("{}/?authuser={n}", self.base)
    }

    // ------------------------------------------------------------ the tab

    async fn cmd(
        &self,
        action: &str,
        args: Value,
        tab: Option<i64>,
        timeout: f64,
    ) -> Result<Value, ColabError> {
        self.bridge
            .command(action, args, tab, timeout)
            .await
            .map_err(|e| {
                let kind = match e.kind.as_str() {
                    "offline" => ErrorKind::Offline,
                    "tab" => ErrorKind::Signin,
                    _ => ErrorKind::Error,
                };
                ColabError::new(kind, e.message)
            })
    }

    /// Our Colab tab, on account number `n`: the kept one if it's still on Colab, else a new one.
    async fn ensure_tab(&self, n: i64) -> Result<i64, ColabError> {
        let kept = self.live().tab;
        if let Some(tab) = kept {
            let info = self.cmd("get", Value::Null, Some(tab), 10.0).await?;
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            if jardin_core::json::truthy(Some(&info)) && netloc(url) == netloc(&self.base) {
                if query_values(url, "authuser") != [n.to_string()] {
                    self.cmd("load", json!({"url": self.url(n)}), Some(tab), 15.0)
                        .await?;
                }
                return Ok(tab);
            }
            // Closed, or you took it elsewhere: it's yours now, a new one is opened.
            self.live().tab = None;
        }
        let opened = self
            .cmd(
                "open",
                json!({"url": self.url(n), "windowId": (self.window)()}),
                None,
                15.0,
            )
            .await?;
        let tab = opened
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| ColabError::error("The extension didn't say which tab it opened"))?;
        self.live().tab = Some(tab);
        Ok(tab)
    }

    async fn close_tab(&self) {
        let tab = self.live().tab.take();
        if let Some(tab) = tab {
            let _ = self
                .bridge
                .command("close", Value::Null, Some(tab), 10.0)
                .await;
        }
    }

    /// Runs a `colab.js` action in our tab on account number `n`, waiting for the page (and its
    /// script) to load.
    async fn in_tab(&self, action: &str, args: Value, n: i64) -> Result<Value, ColabError> {
        let tab = self.ensure_tab(n).await?;
        let end = self.clock.now() + PAGE_WAIT;
        loop {
            let e = match self.cmd(action, args.clone(), Some(tab), 25.0).await {
                Ok(v) => return Ok(v),
                Err(e) => e,
            };
            let info = self.cmd("get", Value::Null, Some(tab), 10.0).await?;
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            if hostname(url).starts_with("accounts.google.") {
                return Err(ColabError::signin(format!(
                    "Sign in to Google in Firefox as {} to read Colab",
                    self.account()
                )));
            }
            if info.is_null() {
                self.live().tab = None;
                return Err(ColabError::error("The Colab tab was closed"));
            }
            // Colab's own answer, a sign-in, the extension gone: no use asking again.
            if !e.message.contains("isn't ready") || self.clock.now() > end {
                return Err(e);
            }
            self.clock.sleep(RETRY).await; // the page or its script isn't there yet
        }
    }

    // ------------------------------------------------------------ checking

    /// Reads the account's units and runtimes, finding its number first if need be.
    async fn read(&self) -> Result<(Info, Vec<Runtime>), ColabError> {
        let acct = self.account();
        if acct.is_empty() {
            return Err(ColabError::account(NO_ACCOUNT));
        }
        if !EMAIL.is_match(&acct) {
            return Err(ColabError::account(format!(
                "The Colab account in Settings › Code isn't an email: {acct}"
            )));
        }
        if !self.bridge.connected() {
            return Err(ColabError::offline(OFFLINE));
        }
        let known = self.authuser();
        // At its number first; looked for from the first account when it isn't there.
        let order: Vec<i64> = known.into_iter().chain(0..MAX_ACCOUNTS).collect();
        let mut seen_at: Vec<(String, i64)> = Vec::new();
        for (i, &n) in order.iter().enumerate() {
            let r = self
                .in_tab("colab_read", json!({"authuser": n, "expect": acct}), n)
                .await?;
            let seen = r
                .get("account")
                .and_then(Value::as_str)
                .map(str::to_lowercase)
                .filter(|s| !s.is_empty());
            self.live().account_seen = seen.clone();
            let first_try = i == 0 && known.is_some();
            // The right account, or the page didn't say, on the number it was found at.
            if seen.as_deref() == Some(acct.as_str()) || (seen.is_none() && first_try) {
                if Some(n) != known {
                    self.keep_authuser(Some(n));
                    tracing::info!("colab: {acct} is account number {n} in Firefox");
                }
                return parse(&r);
            }
            let Some(seen) = seen else {
                return Err(ColabError::signin(format!(
                    "Colab's page doesn't show which account it's on, so {acct} can't be found among the Google accounts signed in to Firefox"
                )));
            };
            if first_try {
                continue; // not at its number any more: looked for from the first
            }
            if seen_at.iter().any(|(e, _)| *e == seen) {
                break; // past the last account: Google shows an earlier one again
            }
            seen_at.push((seen, n));
        }
        self.keep_authuser(None);
        let others: Vec<String> = seen_at
            .iter()
            .map(|(e, i)| format!("{e} (u/{i})"))
            .collect();
        let others = if others.is_empty() {
            "none found".to_string()
        } else {
            others.join(", ")
        };
        Err(ColabError::signin(format!(
            "{acct} isn't signed in to Google in Firefox (signed in: {others}). Sign in there, then Refresh"
        )))
    }

    /// Checks now, and tells the UI.
    pub async fn check(&self) -> ColabState {
        let _one = self.checking.lock().await;
        let now = self.clock.now();
        match self.read().await {
            Err(e) => {
                if !matches!(e.kind, ErrorKind::Account | ErrorKind::Offline) {
                    tracing::warn!("colab: {e}");
                }
                self.live().error = Some(e);
                self.close_tab().await;
            }
            Ok((info, runtimes)) => {
                let kept = history::record(&self.db, &info, &runtimes, now);
                let none_running = runtimes.is_empty();
                {
                    let mut live = self.live();
                    live.error = kept.err().map(|e| {
                        tracing::error!("colab: can't keep the check: {e:#}");
                        ColabError::error(format!("Couldn't keep what Colab said: {e:#}"))
                    });
                    live.info = Some(info);
                    live.runtimes = runtimes;
                }
                if none_running {
                    self.close_tab().await; // kept only while a runtime runs
                }
            }
        }
        self.live().checked_at = Some(now);
        let state = self.state();
        self.push(&state);
        state
    }

    fn push(&self, state: &ColabState) {
        self.ui.send(json!({"type": "colab", "colab": state}));
    }

    /// Time to the next check: `colab_poll_min`, every 2 minutes at most while a runtime runs.
    pub fn interval(&self) -> Duration {
        let cfg = self.config.config();
        let minutes = number(cfg.get("colab_poll_min"))
            .filter(|m| *m != 0.0 && m.is_finite())
            .unwrap_or(10.0);
        let base = minutes.max(1.0) * 60.0;
        let secs = if self.live().runtimes.is_empty() {
            base
        } else {
            base.min(RUNNING_POLL)
        };
        Duration::from_secs_f64(secs)
    }

    /// Check again now (Refresh, the account changed in Settings).
    pub fn poke(&self) {
        self.wake.send_replace(true);
    }

    /// The extension (re)connected: check, unless the account couldn't be found or read, which
    /// waits for you (Refresh, Settings) rather than opening a tab each time Firefox reconnects.
    pub fn poke_connected(&self) {
        let waits = self
            .live()
            .error
            .as_ref()
            .is_some_and(|e| e.kind != ErrorKind::Offline);
        if !waits {
            self.poke();
        }
    }

    fn waits_for_you(&self) -> bool {
        self.live()
            .error
            .as_ref()
            .is_some_and(|e| matches!(e.kind, ErrorKind::Signin | ErrorKind::Account))
    }

    /// Checks on schedule, and when poked, until the task is dropped.
    pub async fn run_forever(&self) {
        let mut wake = self.wake.subscribe();
        self.clock.sleep(STARTUP).await; // let the extension connect first
        let mut woke = true;
        loop {
            self.wake.send_replace(false);
            if !woke && self.waits_for_you() {
                // Not found or not readable: no new tab until you Refresh or change the account.
            } else if self.bridge.connected() && !self.account().is_empty() {
                self.check().await;
            } else {
                let err = if self.account().is_empty() {
                    ColabError::account(NO_ACCOUNT)
                } else {
                    ColabError::offline(OFFLINE)
                };
                let changed = {
                    let mut live = self.live();
                    let changed = live.error.as_ref() != Some(&err);
                    live.error = Some(err);
                    changed
                };
                if changed {
                    self.push(&self.state());
                }
            }
            let interval = self.interval();
            tokio::select! {
                _ = wake.wait_for(|set| *set) => woke = true,
                _ = self.clock.sleep(interval) => woke = false,
            }
        }
    }

    /// Ends a running runtime, as the account, in our Colab tab; then checks.
    pub async fn stop_runtime(&self, endpoint: &str) -> Result<ColabState, ColabError> {
        if !self.live().runtimes.iter().any(|r| r.endpoint == endpoint) {
            return Err(ColabError::error(
                "No such Colab runtime is running (refresh first)",
            ));
        }
        {
            let _one = self.checking.lock().await;
            let n = self.authuser().ok_or_else(|| {
                ColabError::error("Refresh first: the Colab account hasn't been found yet")
            })?;
            self.in_tab("colab_end", json!({"authuser": n, "endpoint": endpoint}), n)
                .await?;
        }
        Ok(self.check().await)
    }

    // ------------------------------------------------------------ what the UI shows

    pub fn state(&self) -> ColabState {
        let now = self.clock.now();
        let (live_eps, checked_at, account_seen, error, info) = {
            let l = self.live();
            let eps: Vec<String> = l.runtimes.iter().map(|r| r.endpoint.clone()).collect();
            (
                eps,
                l.checked_at,
                l.account_seen.clone(),
                l.error.clone(),
                l.info.clone().unwrap_or_default(),
            )
        };
        let rows = history::runtimes(&self.db).unwrap_or_else(|e| {
            tracing::error!("colab: can't read the runtimes kept: {e:#}");
            Vec::new()
        });
        // Until the first check after a restart, what was running then is shown as running.
        let (running, ended): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| {
            r.ended.is_none() && (checked_at.is_none() || live_eps.contains(&r.endpoint))
        });
        let used = |days: f64| history::used_since(&self.db, now - days * 86400.0).unwrap_or(0.0);
        let hours_left = match (info.balance, info.rate) {
            (Some(b), Some(r)) if r != 0.0 => Some(b / r),
            _ => None,
        };
        let account = self.account();
        ColabState {
            account: (!account.is_empty()).then_some(account),
            account_seen,
            authuser: self.authuser(),
            checked_at,
            error,
            balance: info.balance,
            rate: info.rate,
            hours_left,
            gpus: info.gpus,
            tpus: info.tpus,
            split_estimate: running.len() > 1,
            running,
            ended: ended.into_iter().take(50).collect(),
            used: Used {
                day: used(1.0),
                week: used(7.0),
                month: used(30.0),
            },
            by_day: history::by_day(&self.db, now, 30).unwrap_or_default(),
        }
    }

    /// Our Colab tab, if one is open (tests).
    #[cfg(test)]
    pub(crate) fn tab(&self) -> Option<i64> {
        self.live().tab
    }

    /// Forgets the account's number (tests).
    #[cfg(test)]
    pub(crate) fn forget_authuser(&self) {
        self.keep_authuser(None)
    }
}
