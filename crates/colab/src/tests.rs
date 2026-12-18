//! Colab's compute units and runtimes, read through a stand-in for the Firefox extension (what
//! the extension's `colab.js` answers): the Python server's `tests/test_colab.py`, check for
//! check (39 of them), on a clock that tests move (tokio's paused time), so the schedule is
//! tested without waiting for it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jardin_bridge::BridgeError;
use jardin_core::config::ConfigSource;
use jardin_core::events::UiHub;
use jardin_core::time::Clock;
use jardin_store::Db;
use serde_json::{Value, json};

use crate::url::query_values;
use crate::{Colab, ColabBridge, ColabState, DEFAULT_URL, ErrorKind};

// ------------------------------------------------------------ stand-ins

/// The account a page shows.
#[derive(Clone)]
enum PageAccount {
    /// The one the URL's `?authuser=` names.
    FromUrl,
    /// This one (None: the page doesn't say).
    Says(Option<String>),
}

/// Firefox with the extension: tabs, and colab.js in the Colab ones. Signed in to Google as
/// `accounts` in that order (`?authuser=N` is the Nth; past the last, Google shows the first).
struct Firefox {
    connected: bool,
    tabs: BTreeMap<i64, String>,
    next_id: i64,
    calls: Vec<(String, Value, Option<i64>)>,
    balance: f64,
    rate: f64,
    assignments: Vec<Value>,
    accounts: Vec<String>,
    page_account: PageAccount,
    /// colab_read fails this many times, as before the script has loaded.
    not_ready: u32,
    /// The tab ends up on Google's sign-in page.
    signed_out: bool,
}

const NOT_READY: &str = "the page isn't ready (the extension's script hasn't loaded in it yet)";

impl Firefox {
    fn n(url: &str) -> i64 {
        // Colab doesn't take an email: the first account.
        query_values(url, "authuser")
            .first()
            .and_then(|q| q.parse().ok())
            .unwrap_or(0)
    }

    fn shown(&self, url: &str) -> Option<String> {
        match &self.page_account {
            PageAccount::Says(a) => a.clone(),
            PageAccount::FromUrl => {
                let n = Self::n(url) as usize;
                Some(self.accounts.get(n).unwrap_or(&self.accounts[0]).clone())
            }
        }
    }

    fn command(
        &mut self,
        action: &str,
        args: Value,
        tab: Option<i64>,
    ) -> Result<Value, BridgeError> {
        self.calls.push((action.to_string(), args.clone(), tab));
        if !self.connected {
            return Err(BridgeError::new(
                "offline",
                "The Firefox extension isn't connected",
            ));
        }
        match action {
            "open" => {
                self.next_id += 1;
                let mut url = args["url"].as_str().unwrap().to_string();
                if self.signed_out {
                    url =
                        format!("https://accounts.google.com/v3/signin/identifier?continue={url}");
                }
                self.tabs.insert(self.next_id, url);
                return Ok(json!({"id": self.next_id, "windowId": args["windowId"]}));
            }
            "load" => {
                self.tabs
                    .insert(tab.unwrap(), args["url"].as_str().unwrap().to_string());
                return Ok(json!(true));
            }
            "get" => {
                return Ok(tab
                    .and_then(|t| self.tabs.get(&t))
                    .map_or(Value::Null, |u| json!({"id": tab, "url": u})));
            }
            "close" => {
                self.tabs.remove(&tab.unwrap());
                return Ok(json!(true));
            }
            _ => {}
        }
        let Some(url) = tab.and_then(|t| self.tabs.get(&t)).cloned() else {
            return Err(BridgeError::new("tab", "the tab was closed"));
        };
        if !url
            .split('?')
            .next()
            .unwrap()
            .contains("colab.research.google.com")
        {
            return Err(BridgeError::new("page", NOT_READY));
        }
        match action {
            "colab_read" => {
                if self.not_ready > 0 {
                    self.not_ready -= 1;
                    return Err(BridgeError::new("page", NOT_READY));
                }
                let seen = self.shown(&url);
                if let (Some(expect), Some(s)) = (args["expect"].as_str(), &seen) {
                    if s != expect {
                        return Ok(json!({"url": url, "account": s}));
                    }
                }
                assert_eq!(
                    args["authuser"].as_i64(),
                    Some(Self::n(&url)),
                    "{args} on {url}"
                );
                Ok(json!({"url": url, "account": seen,
                    "ccu": {"currentBalance": self.balance, "consumptionRateHourly": self.rate,
                            "assignmentsCount": self.assignments.len(), "eligibleGpus": ["T4", "A100"], "eligibleTpus": []},
                    "assignments": {"assignments": self.assignments}}))
            }
            "colab_end" => {
                self.assignments
                    .retain(|a| a["endpoint"] != args["endpoint"]);
                Ok(json!(true))
            }
            _ => Err(BridgeError::new(
                "config",
                format!("unknown action: {action}"),
            )),
        }
    }
}

struct FakeBridge(Mutex<Firefox>);

impl FakeBridge {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Firefox {
            connected: true,
            tabs: BTreeMap::new(),
            next_id: 100,
            calls: Vec::new(),
            balance: 100.0,
            rate: 0.0,
            assignments: Vec::new(),
            accounts: vec![
                "first@example.com".into(),
                "other@example.com".into(),
                "me@example.com".into(),
            ],
            page_account: PageAccount::FromUrl,
            not_ready: 0,
            signed_out: false,
        })))
    }

    fn with<R>(&self, f: impl FnOnce(&mut Firefox) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }

    fn actions(&self, name: &str) -> Vec<(Value, Option<i64>)> {
        self.with(|f| {
            f.calls
                .iter()
                .filter(|c| c.0 == name)
                .map(|c| (c.1.clone(), c.2))
                .collect()
        })
    }

    fn accounts(&self, list: &[&str]) {
        self.with(|f| f.accounts = list.iter().map(|s| s.to_string()).collect());
    }
}

#[async_trait::async_trait]
impl ColabBridge for FakeBridge {
    async fn command(
        &self,
        action: &str,
        args: Value,
        tab_id: Option<i64>,
        _timeout: f64,
    ) -> Result<Value, BridgeError> {
        self.with(|f| f.command(action, args, tab_id))
    }
    fn connected(&self) -> bool {
        self.with(|f| f.connected)
    }
}

struct Config(Mutex<Value>);

impl Config {
    fn set(&self, key: &str, v: Value) {
        self.0.lock().unwrap()[key] = v;
    }
}

impl ConfigSource for Config {
    fn config(&self) -> Value {
        self.0.lock().unwrap().clone()
    }
}

/// Seconds since the epoch on tokio's clock, which a paused test runtime moves only when every
/// task waits (and then straight to the next timer): from noon today, so no check is on the
/// other side of midnight from another.
struct TestClock {
    base: f64,
    start: tokio::time::Instant,
}

impl TestClock {
    fn new() -> Arc<Self> {
        let noon = crate::history::local_midnight(jardin_core::time::now()) + 12.0 * 3600.0;
        Arc::new(Self {
            base: noon,
            start: tokio::time::Instant::now(),
        })
    }
}

#[async_trait::async_trait]
impl Clock for TestClock {
    fn now(&self) -> f64 {
        self.base + self.start.elapsed().as_secs_f64()
    }
    async fn sleep(&self, d: Duration) {
        tokio::time::sleep(d).await
    }
}

// ------------------------------------------------------------ checks

#[derive(Default)]
struct Checks {
    passed: usize,
    failed: Vec<String>,
}

impl Checks {
    fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Debug) {
        if ok {
            self.passed += 1;
            println!("PASS {name}");
        } else {
            println!("FAIL {name}: {detail:?}");
            self.failed.push(name.into());
        }
    }
}

fn units(s: &ColabState) -> BTreeMap<String, f64> {
    s.running
        .iter()
        .map(|r| (r.endpoint.clone(), r.units))
        .collect()
}

fn kind(s: &ColabState) -> Option<ErrorKind> {
    s.error.as_ref().map(|e| e.kind)
}

/// Some time between two checks, as there always is.
async fn later() {
    tokio::time::advance(Duration::from_secs(30)).await;
}

#[tokio::test(start_paused = true)]
async fn colab_through_the_extension() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("state.db");
    let cfg = Arc::new(Config(Mutex::new(
        json!({"colab_account": "", "colab_poll_min": 10}),
    )));
    let ui = UiHub::new();
    let mut sent = ui.subscribe();
    let fb = FakeBridge::new();
    let clock = TestClock::new();
    let mut c = Checks::default();
    let colab = |window: Option<i64>| {
        Colab::with_clock(
            Db::open(&db_path).unwrap(),
            cfg.clone(),
            ui.clone(),
            fb.clone(),
            Arc::new(move || window),
            DEFAULT_URL.to_string(),
            clock.clone(),
        )
    };
    let col = colab(Some(7));

    let s = col.check().await;
    c.check(
        "no account set: says so, opens nothing",
        kind(&s) == Some(ErrorKind::Account) && fb.with(|f| f.calls.is_empty()),
        &s.error,
    );
    let last = std::iter::from_fn(|| sent.try_recv().ok()).last();
    c.check(
        "the UI is told",
        last.as_ref().is_some_and(|m| m["type"] == "colab"),
        &last,
    );

    cfg.set("colab_account", json!("Me@Example.com"));
    fb.with(|f| f.connected = false);
    later().await;
    let s = col.check().await;
    c.check(
        "extension not connected: says so",
        kind(&s) == Some(ErrorKind::Offline),
        &s.error,
    );
    fb.with(|f| {
        f.connected = true;
        f.assignments = vec![json!({"endpoint": "gpu-t4-s-abc", "variant": 1, "accelerator": "T4", "machineShape": 0})];
        f.rate = 1.76;
        f.not_ready = 2;
    });
    later().await;
    let s = col.check().await;
    c.check(
        "compute units read",
        s.error.is_none() && s.balance == Some(100.0) && s.rate == Some(1.76),
        &s.error,
    );
    let opened = fb.actions("open");
    c.check(
        "one Colab tab, in the server's window, on the first account to start with",
        opened.len() == 1
            && opened[0].0["url"] == "https://colab.research.google.com/?authuser=0"
            && opened[0].0["windowId"] == 7,
        &opened,
    );
    let loads: Vec<Value> = fb
        .actions("load")
        .into_iter()
        .map(|(a, _)| a["url"].clone())
        .collect();
    c.check(
        "the account found by the one each page shows: u/0, u/1, then u/2 (in the same tab)",
        loads
            == [
                json!("https://colab.research.google.com/?authuser=1"),
                json!("https://colab.research.google.com/?authuser=2"),
            ],
        &loads,
    );
    let reads = fb.actions("colab_read");
    c.check(
        "waits for the page's script, then asks with the account's number",
        reads.last().unwrap().0 == json!({"authuser": 2, "expect": "me@example.com"})
            && reads.len() == 5,
        &reads,
    );
    c.check(
        "the page's account is noted, and its number",
        s.account_seen.as_deref() == Some("me@example.com") && s.authuser == Some(2),
        (&s.account_seen, s.authuser),
    );
    c.check(
        "hours left at this rate",
        (s.hours_left.unwrap() - 100.0 / 1.76).abs() < 1e-6,
        s.hours_left,
    );
    c.check(
        "a runtime is running, named",
        s.running.len() == 1
            && s.running[0].variant.as_deref() == Some("GPU")
            && s.running[0].accelerator.as_deref() == Some("T4")
            && s.running[0].shape.as_deref() == Some("Standard"),
        &s.running,
    );
    c.check("the plan's accelerators", s.gpus == ["T4", "A100"], &s.gpus);
    let tab = col.tab();
    c.check(
        "while a runtime runs, the tab stays open, checks every 2 minutes",
        tab.is_some_and(|t| fb.with(|f| f.tabs.contains_key(&t)))
            && col.interval() == Duration::from_secs(120),
        (tab, col.interval()),
    );

    fb.with(|f| f.balance = 98.0);
    let n_reads = fb.actions("colab_read").len();
    later().await;
    let s = col.check().await;
    c.check(
        "the kept tab is used again, straight on the account's number",
        fb.actions("open").len() == 1
            && fb.actions("colab_read").len() == n_reads + 1
            && fb.actions("load").len() == 2,
        fb.with(|f| f.calls.len()),
    );
    c.check(
        "a drop of the balance is the runtime's",
        s.running[0].units == 2.0 && !s.split_estimate,
        &s.running,
    );
    c.check(
        "used today",
        s.used.day == 2.0 && s.used.month == 2.0,
        &s.used,
    );
    c.check(
        "used per day, today's bar",
        s.by_day.last().unwrap().units == 2.0 && s.by_day.len() == 30,
        &s.by_day[s.by_day.len().saturating_sub(3)..],
    );

    fb.with(|f| {
        f.assignments.push(json!({"endpoint": "tpu-v2-xyz", "variant": 2, "accelerator": "V28", "machineShape": 1}));
        f.balance = 97.0;
    });
    later().await;
    let s = col.check().await;
    let u = units(&s);
    c.check(
        "a new runtime doesn't get the drop before it was seen",
        u == BTreeMap::from([
            ("gpu-t4-s-abc".to_string(), 3.0),
            ("tpu-v2-xyz".to_string(), 0.0),
        ]),
        &u,
    );
    fb.with(|f| f.balance = 96.0);
    later().await;
    let s = col.check().await;
    let u = units(&s);
    c.check(
        "two runtimes share a drop evenly, marked as an estimate",
        u == BTreeMap::from([
            ("gpu-t4-s-abc".to_string(), 3.5),
            ("tpu-v2-xyz".to_string(), 0.5),
        ]) && s.split_estimate,
        &u,
    );

    fb.with(|f| f.balance = 196.0); // bought more
    later().await;
    let s = col.check().await;
    c.check("a top-up isn't usage", s.used.day == 4.0, &s.used);

    let taken = col.tab().unwrap();
    fb.with(|f| f.tabs.insert(taken, "https://www.example.com/".into())); // you used the tab for something else
    later().await;
    let s = col.check().await;
    c.check(
        "a kept tab you took elsewhere is left to you, a new one opened",
        s.error.is_none()
            && fb.actions("open").len() == 2
            && fb.with(|f| f.tabs.get(&taken).cloned()).as_deref()
                == Some("https://www.example.com/"),
        (&s.error, fb.actions("open")),
    );
    fb.with(|f| f.tabs.remove(&taken));

    let refused = col.stop_runtime("nope").await;
    c.check(
        "ending a runtime that isn't running is refused",
        refused.is_err(),
        refused.err(),
    );
    later().await;
    let s = col.stop_runtime("tpu-v2-xyz").await.unwrap();
    let ends = fb.actions("colab_end");
    c.check(
        "ending a runtime: asked in the Colab tab, as the account",
        ends.last()
            .is_some_and(|e| e.0 == json!({"authuser": 2, "endpoint": "tpu-v2-xyz"})),
        &ends,
    );
    c.check(
        "an ended runtime moves to Ended",
        s.running
            .iter()
            .map(|r| r.endpoint.as_str())
            .collect::<Vec<_>>()
            == ["gpu-t4-s-abc"]
            && s.ended[0].endpoint == "tpu-v2-xyz"
            && s.ended[0].ended.is_some(),
        &s.ended,
    );

    fb.with(|f| {
        f.page_account = PageAccount::Says(None); // the page doesn't show the account: read on the number it was found at
        f.balance = 196.0;
    });
    later().await;
    let s = col.check().await;
    c.check(
        "when the page doesn't name its account, its known number is read (not marked as checked)",
        s.error.is_none() && s.account_seen.is_none(),
        &s.error,
    );
    fb.with(|f| f.page_account = PageAccount::FromUrl);

    fb.accounts(&["first@example.com", "me@example.com"]); // signed out of one: the numbers moved
    later().await;
    let s = col.check().await;
    c.check(
        "the account moved to another number: found again",
        s.error.is_none() && s.authuser == Some(1),
        (&s.error, s.authuser),
    );

    fb.accounts(&["first@example.com", "other@example.com"]);
    let before = s.balance;
    fb.with(|f| f.balance = 150.0);
    later().await;
    let s = col.check().await;
    c.check(
        "the account isn't signed in: says so, with the ones that are, nothing recorded",
        kind(&s) == Some(ErrorKind::Signin)
            && s.error
                .as_ref()
                .unwrap()
                .message
                .contains("other@example.com (u/1)")
            && s.balance == before
            && s.authuser.is_none(),
        &s.error,
    );
    c.check(
        "its tab is closed",
        fb.with(|f| f.tabs.is_empty()),
        fb.with(|f| f.tabs.clone()),
    );
    fb.accounts(&["first@example.com", "other@example.com", "me@example.com"]);
    fb.with(|f| {
        f.balance = 196.0;
        f.assignments.clear();
    });
    later().await;
    let s = col.check().await;
    c.check(
        "no runtime: the tab is closed, back to colab_poll_min",
        s.running.is_empty()
            && fb.with(|f| f.tabs.is_empty())
            && col.interval() == Duration::from_secs(600),
        (fb.with(|f| f.tabs.clone()), col.interval()),
    );

    col.forget_authuser();
    fb.with(|f| f.signed_out = true);
    later().await;
    let s = col.check().await;
    c.check(
        "signed out: says to sign in as the account",
        kind(&s) == Some(ErrorKind::Signin)
            && s.error.as_ref().unwrap().message.contains("me@example.com"),
        &s.error,
    );
    c.check(
        "the sign-in tab is closed again",
        fb.with(|f| f.tabs.is_empty()),
        fb.with(|f| f.tabs.clone()),
    );
    fb.with(|f| f.signed_out = false);

    cfg.set("colab_account", json!("not an email"));
    later().await;
    let s = col.check().await;
    c.check(
        "an account that isn't an email is refused",
        kind(&s) == Some(ErrorKind::Account),
        &s.error,
    );
    cfg.set("colab_account", json!("me@example.com"));
    later().await;
    let s = col.check().await;
    c.check(
        "found again",
        s.error.is_none() && s.authuser == Some(2),
        &s.error,
    );

    // A new server keeps the history and the last figures.
    let col2 = colab(None);
    let s = col2.state();
    c.check(
        "history survives a restart",
        s.ended.len() == 2 && s.used.day == 4.0,
        (s.ended.len(), &s.used),
    );
    c.check("the last figures too", s.balance == Some(196.0), s.balance);
    c.check(
        "the account's number survives a restart",
        col2.authuser() == Some(2),
        col2.authuser(),
    );

    // The loop: a poke checks at once.
    fb.with(|f| f.calls.clear());
    let looping = col2.clone();
    let task = tokio::spawn(async move { looping.run_forever().await });
    tokio::time::sleep(Duration::from_secs_f64(5.3)).await;
    let first = fb.actions("colab_read").len();
    col2.poke();
    tokio::time::sleep(Duration::from_secs_f64(0.3)).await;
    c.check(
        "the loop checks, and again when poked",
        first == 1 && fb.actions("colab_read").len() == 2,
        (first, fb.actions("colab_read").len()),
    );

    // Not signed in: no new tab until you ask, however often Firefox reconnects or time passes.
    fb.accounts(&["first@example.com"]);
    col2.poke();
    tokio::time::sleep(Duration::from_secs_f64(0.5)).await;
    let s = col2.state();
    c.check(
        "not signed in: the error is shown",
        kind(&s) == Some(ErrorKind::Signin),
        &s.error,
    );
    let opens = fb.actions("open").len();
    col2.poke_connected();
    cfg.set("colab_poll_min", json!(0.0001)); // a check due every minute (the least)
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    c.check(
        "... and no tab opens again on its own (reconnects, the schedule)",
        fb.actions("open").len() == opens,
        fb.actions("open"),
    );
    fb.accounts(&["first@example.com", "me@example.com"]);
    col2.poke(); // Refresh, or the account changed in Settings
    tokio::time::sleep(Duration::from_secs_f64(0.5)).await;
    let s = col2.state();
    c.check(
        "Refresh tries again",
        s.error.is_none() && col2.authuser() == Some(1),
        &s.error,
    );
    task.abort();

    println!("{} passed, {} failed", c.passed, c.failed.len());
    assert!(c.failed.is_empty(), "failed: {:?}", c.failed);
    assert_eq!(c.passed, 39, "every check ran");
}

// ------------------------------------------------------------ the schedule, the API

fn reads(fb: &FakeBridge) -> usize {
    fb.actions("colab_read").len()
}

/// A Colab on a fresh database, for `me@example.com` (found at u/2).
fn fresh(fb: &Arc<FakeBridge>, account: &str) -> (Arc<Colab>, Arc<Config>, UiHub) {
    let cfg = Arc::new(Config(Mutex::new(
        json!({"colab_account": account, "colab_poll_min": 10}),
    )));
    let ui = UiHub::new();
    let c = Colab::with_clock(
        Db::memory().unwrap(),
        cfg.clone(),
        ui.clone(),
        fb.clone(),
        Arc::new(|| None),
        format!("{DEFAULT_URL}/"),
        TestClock::new(),
    );
    (c, cfg, ui)
}

async fn sleep(secs: f64) {
    tokio::time::sleep(Duration::from_secs_f64(secs)).await;
}

#[tokio::test(start_paused = true)]
async fn checks_on_schedule() {
    let fb = FakeBridge::new();
    let (c, cfg, _ui) = fresh(&fb, "me@example.com");
    let looping = c.clone();
    let task = tokio::spawn(async move { looping.run_forever().await });

    sleep(4.9).await;
    assert_eq!(reads(&fb), 0, "the extension gets 5 seconds to connect");
    sleep(0.2).await;
    let found = reads(&fb);
    assert!(found >= 1, "then the first check");
    sleep(590.0).await;
    assert_eq!(reads(&fb), found, "nothing before colab_poll_min");
    sleep(20.0).await;
    assert_eq!(reads(&fb), found + 1, "the next one on time");

    // A runtime: every 2 minutes.
    fb.with(|f| f.assignments = vec![json!({"endpoint": "gpu-1", "variant": 1})]);
    c.poke();
    sleep(0.1).await;
    assert_eq!(reads(&fb), found + 2);
    sleep(121.0).await;
    assert_eq!(reads(&fb), found + 3);

    // colab_poll_min changes take effect at the next round; below a minute is a minute.
    fb.with(|f| f.assignments.clear());
    cfg.set("colab_poll_min", json!(0));
    c.poke();
    sleep(0.1).await;
    let n = reads(&fb);
    sleep(599.0).await;
    assert_eq!(reads(&fb), n, "0 is the default, 10 minutes");
    cfg.set("colab_poll_min", json!("0.5"));
    sleep(2.0).await;
    let n = reads(&fb);
    sleep(61.0).await;
    assert_eq!(reads(&fb), n + 1, "half a minute is a minute");
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn a_poke_during_a_check_isnt_lost() {
    let fb = FakeBridge::new();
    // The page takes its time: each read waits for the script twice.
    fb.with(|f| f.not_ready = 2);
    let (c, _cfg, _ui) = fresh(&fb, "me@example.com");
    let looping = c.clone();
    let task = tokio::spawn(async move { looping.run_forever().await });
    sleep(5.5).await; // in the first check, waiting for the page
    c.poke();
    sleep(30.0).await;
    let first = fb
        .actions("colab_read")
        .iter()
        .filter(|(a, _)| a["authuser"] == 2)
        .count();
    assert_eq!(
        first, 2,
        "the poke during the first check made a second one"
    );
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn offline_and_no_account_are_said_once() {
    let fb = FakeBridge::new();
    fb.with(|f| f.connected = false);
    let (c, cfg, ui) = fresh(&fb, "me@example.com");
    let mut pushed = ui.subscribe();
    let looping = c.clone();
    let task = tokio::spawn(async move { looping.run_forever().await });
    sleep(5.0 + 3.0 * 600.0 + 1.0).await;
    let msgs: Vec<_> = std::iter::from_fn(|| pushed.try_recv().ok()).collect();
    assert_eq!(msgs.len(), 1, "said once, not every round: {msgs:?}");
    assert_eq!(msgs[0]["colab"]["error"]["kind"], "offline");
    assert!(
        fb.with(|f| f.calls.is_empty()),
        "nothing asked of an extension that isn't there"
    );

    // It connects: checked at once.
    fb.with(|f| f.connected = true);
    c.poke_connected();
    sleep(0.5).await;
    assert_eq!(c.state().error, None);
    assert_eq!(c.authuser(), Some(2));

    cfg.set("colab_account", json!(""));
    sleep(601.0).await;
    let s = c.state();
    assert_eq!(kind(&s), Some(ErrorKind::Account));
    assert_eq!(s.account, None);
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn the_api() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let fb = FakeBridge::new();
    fb.with(|f| {
        f.assignments =
            vec![json!({"endpoint": "gpu-1", "variant": 1, "accelerator": "T4", "machineShape": 0})]
    });
    let (c, _cfg, _ui) = fresh(&fb, "me@example.com");
    let app = crate::routes(c.clone());
    let call = |method: &str, uri: &str| {
        let app = app.clone();
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let body: Value =
                serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            (status, body)
        }
    };

    let (status, s) = call("GET", "/api/colab").await;
    assert_eq!(status, StatusCode::OK);
    let keys: Vec<&str> = s.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "account",
            "account_seen",
            "authuser",
            "checked_at",
            "error",
            "balance",
            "rate",
            "hours_left",
            "gpus",
            "tpus",
            "running",
            "split_estimate",
            "ended",
            "used",
            "by_day"
        ]
    );
    assert!(s["checked_at"].is_null() && s["error"].is_null());

    let (status, s) = call("POST", "/api/colab/refresh").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (s["balance"].as_f64(), s["authuser"].as_i64()),
        (Some(100.0), Some(2))
    );
    assert_eq!(s["running"][0]["endpoint"], "gpu-1");
    let row: Vec<&str> = s["running"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        row,
        [
            "endpoint",
            "variant",
            "accelerator",
            "shape",
            "first_seen",
            "last_seen",
            "ended",
            "units"
        ]
    );
    assert_eq!(s["used"], json!({"day": 0.0, "week": 0.0, "month": 0.0}));
    assert_eq!(s["by_day"].as_array().unwrap().len(), 30);

    let (status, e) = call("POST", "/api/colab/runtimes/nope/stop").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        e["detail"],
        "No such Colab runtime is running (refresh first)"
    );
    let (status, s) = call("POST", "/api/colab/runtimes/gpu-1/stop").await;
    assert_eq!(status, StatusCode::OK, "{s}");
    assert!(s["running"].as_array().unwrap().is_empty());
    assert_eq!(s["ended"][0]["endpoint"], "gpu-1");
}

#[test]
fn a_database_of_the_python_server_opens_as_it_is() {
    let db = Db::memory().unwrap();
    db.with(|c| {
        c.execute_batch(
            "create table colab_samples(t real not null, balance real, rate real, runtimes integer);
             create table colab_meta(key text primary key, value text);
             create table colab_runtimes(endpoint text primary key, variant text, accelerator text, shape text,
               first_seen real not null, last_seen real not null, ended real, units real not null default 0);
             insert into colab_samples values(100, 50.0, 1.5, 1), (200, 49.0, 1.5, 1);
             insert into colab_meta values('authuser', '{\"account\": \"me@example.com\", \"authuser\": 3}');
             insert into colab_runtimes values('gpu-old', 'GPU', 'T4', 'Standard', 100, 200, 300, 1.23456);",
        )
    })
    .unwrap();
    let cfg = Arc::new(Config(Mutex::new(
        json!({"colab_account": "me@example.com"}),
    )));
    let c = Colab::new(
        db,
        cfg,
        UiHub::new(),
        FakeBridge::new(),
        Arc::new(|| None),
        DEFAULT_URL.into(),
    );
    let s = c.state();
    assert_eq!(
        (s.balance, s.rate, s.authuser),
        (Some(49.0), Some(1.5), Some(3))
    );
    assert_eq!(s.ended[0].units, 1.235);
}
