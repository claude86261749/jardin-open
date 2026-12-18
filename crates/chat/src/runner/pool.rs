//! The tabs: a pool of site tabs, each holding (as far as the runner knows) one chat's
//! Temporary conversation.
//!
//! Tabs are only a cache: losing one costs a replay. The pool is kept in line with Firefox
//! ([`Runner::refresh_pool`]): closed tabs are dropped, and after a server restart the pool's
//! own tabs (marked with the pool's id in the page) are adopted again, still hot when they show
//! the same page as before. A tab is made ready for a run by [`Runner::ensure_ready`]: on the
//! right page and account, signed in, the extension's script answering.

use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::Runner;
use crate::accounts::{account_of, active_account, host_of, same_account};
use crate::extension::{Kind, RunError, RunResult};
use crate::provider::{Provider, capitalized};
use crate::settings::RunnerSettings;
use crate::util::py;

/// One tab in the pool and what it holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub tab_id: i64,
    pub provider: String,
    pub page_id: Option<String>,
    pub url: Option<String>,
    pub window_id: Option<i64>,
    pub ready: bool,
    pub hidden: bool,
    pub temporary: String,
    pub model: Value,
    pub errors: Vec<Value>,
    pub opened_at: f64,
    pub last_used: f64,
    // The conversation in the tab, as far as the runner knows.
    pub chat_id: Option<String>,
    pub last_msg: Option<String>,
    pub model_turns: i64,
    pub dirty: bool,
    pub settings_hash: Option<String>,
    pub settings_page: Option<String>,
    /// Model turns before the last run, to read it again.
    pub run_before: i64,
    /// Reload this tab before its next run: its site failed repeatedly in it.
    pub reload_pending: bool,
}

impl Slot {
    pub fn new(tab_id: i64, provider: &str) -> Self {
        Self {
            tab_id,
            provider: provider.into(),
            page_id: None,
            url: None,
            window_id: None,
            ready: false,
            hidden: false,
            temporary: "unknown".into(),
            model: Value::Null,
            errors: vec![],
            opened_at: 0.0,
            last_used: 0.0,
            chat_id: None,
            last_msg: None,
            model_turns: 0,
            dirty: true,
            settings_hash: None,
            settings_page: None,
            run_before: 0,
            reload_pending: false,
        }
    }

    /// The page changed (or may have): what it held is unknown now.
    pub fn forget_page(&mut self) {
        self.chat_id = None;
        self.last_msg = None;
        self.model_turns = 0;
        self.dirty = true;
        self.settings_hash = None;
    }

    pub fn public(&self) -> Value {
        json!({"id": self.tab_id, "provider": self.provider, "url": self.url, "ready": self.ready, "hidden": self.hidden,
               "temporary": self.temporary, "model": self.model, "errors": self.errors,
               "chat_id": if self.dirty { None } else { self.chat_id.clone() }, "last_used": self.last_used})
    }

    fn saved(&self) -> SavedSlot {
        SavedSlot {
            provider: Some(self.provider.clone()),
            page_id: self.page_id.clone(),
            chat_id: self.chat_id.clone(),
            last_msg: self.last_msg.clone(),
            model_turns: self.model_turns,
            dirty: self.dirty,
            settings_hash: self.settings_hash.clone(),
            settings_page: self.settings_page.clone(),
            last_used: self.last_used,
            window_id: self.window_id,
            run_before: self.run_before,
        }
    }

    fn restore(&mut self, s: SavedSlot) {
        if let Some(p) = s.provider {
            self.provider = p;
        }
        self.page_id = s.page_id;
        self.chat_id = s.chat_id;
        self.last_msg = s.last_msg;
        self.model_turns = s.model_turns;
        self.dirty = s.dirty;
        self.settings_hash = s.settings_hash;
        self.settings_page = s.settings_page;
        self.last_used = s.last_used;
        self.window_id = s.window_id;
        self.run_before = s.run_before;
    }

    /// What the page says now (`status`).
    pub fn observe(&mut self, st: &Value) {
        let page = st.get("pageId").and_then(Value::as_str).map(str::to_string);
        if page != self.page_id {
            self.page_id = page;
            self.forget_page();
        }
        self.url = st.get("url").and_then(Value::as_str).map(str::to_string);
        self.ready = jardin_core::json::truthy(st.get("ready"));
        self.hidden = jardin_core::json::truthy(st.get("hidden"));
        self.temporary = st
            .get("temporary")
            .map(py::py_str)
            .unwrap_or_else(|| "unknown".into());
        self.model = st.get("model").cloned().unwrap_or(Value::Null);
        self.errors = st
            .get("errors")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }
}

/// A tab as kept in the kv table (`slots`), to be adopted again after a restart.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedSlot {
    provider: Option<String>,
    page_id: Option<String>,
    chat_id: Option<String>,
    last_msg: Option<String>,
    model_turns: i64,
    dirty: bool,
    settings_hash: Option<String>,
    settings_page: Option<String>,
    last_used: f64,
    window_id: Option<i64>,
    run_before: i64,
}

/// A tab of the pool; held across a run, so a tab dropped from the pool meanwhile changes
/// nothing there.
pub type SlotRef = Arc<Mutex<Slot>>;

pub(crate) fn lk(s: &SlotRef) -> MutexGuard<'_, Slot> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// The tabs, in the order they joined.
pub struct Pool {
    pub(crate) id: String,
    slots: Mutex<Vec<SlotRef>>,
}

impl Pool {
    pub fn new(id: String) -> Self {
        Self {
            id,
            slots: Mutex::new(vec![]),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<SlotRef>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn all(&self) -> Vec<SlotRef> {
        self.lock().clone()
    }

    pub fn of(&self, provider: &str) -> Vec<SlotRef> {
        self.all()
            .into_iter()
            .filter(|s| lk(s).provider == provider)
            .collect()
    }

    pub fn get(&self, tab: i64) -> Option<SlotRef> {
        self.all().into_iter().find(|s| lk(s).tab_id == tab)
    }

    pub fn contains(&self, slot: &SlotRef) -> bool {
        self.lock().iter().any(|s| Arc::ptr_eq(s, slot))
    }

    pub fn insert(&self, slot: Slot) -> SlotRef {
        let tab = slot.tab_id;
        let s = Arc::new(Mutex::new(slot));
        let mut list = self.lock();
        list.retain(|x| lk(x).tab_id != tab);
        list.push(s.clone());
        s
    }

    pub fn remove(&self, tab: i64) -> bool {
        let mut list = self.lock();
        let before = list.len();
        list.retain(|x| lk(x).tab_id != tab);
        list.len() != before
    }

    pub fn public(&self) -> Vec<Value> {
        let mut slots: Vec<Slot> = self.all().iter().map(|s| lk(s).clone()).collect();
        slots.sort_by_key(|s| s.tab_id);
        slots.iter().map(Slot::public).collect()
    }

    pub fn hot_chats(&self) -> Map<String, Value> {
        self.all()
            .iter()
            .filter_map(|s| {
                let s = lk(s);
                s.chat_id
                    .clone()
                    .filter(|_| !s.dirty)
                    .map(|c| (c, json!(s.tab_id)))
            })
            .collect()
    }

    pub fn window_id(&self) -> Option<i64> {
        self.all().iter().find_map(|s| lk(s).window_id)
    }

    fn saved(&self) -> Map<String, Value> {
        self.all()
            .iter()
            .map(|s| {
                let s = lk(s);
                (
                    s.tab_id.to_string(),
                    serde_json::to_value(s.saved()).unwrap_or(Value::Null),
                )
            })
            .collect()
    }
}

/// The tab has gone (closed), as the error says.
fn closed(p: &dyn Provider) -> RunError {
    RunError::new(
        Kind::Tab,
        format!(
            "The {} tab was closed; a new one opens with the next try",
            p.noun()
        ),
    )
}

/// The tab is on Google's sign-in page.
pub fn sign_in_error(url: Option<&str>, p: &dyn Provider, cfg: &RunnerSettings) -> RunError {
    let who = match active_account(cfg) {
        Some(a) => format!(
            "as {} (account {}, chosen in Settings › Accounts)",
            a.label, a.n
        ),
        None => "(with the account in Settings › Runner)".into(),
    };
    RunError::new(
        Kind::Tab,
        format!(
            "The {} tab is on {}. Sign in to Google there {who}, and it will continue by itself",
            p.noun(),
            host_of(url)
        ),
    )
}

/// The account part a tab of this site must be on: the account chosen, else the one in the
/// site's address in Runner settings, else none (any).
pub fn wanted_account(cfg: &RunnerSettings, p: &dyn Provider) -> Option<String> {
    active_account(cfg)
        .map(|a| a.part())
        .or_else(|| account_of(Some(p.address(cfg))))
}

fn url_of(v: &Value) -> Option<String> {
    v.get("url").and_then(Value::as_str).map(str::to_string)
}

fn is_sign_in(url: Option<&str>) -> bool {
    host_of(url).starts_with("accounts.google.")
}

impl Runner {
    pub(crate) fn save_slots(&self) {
        if let Err(e) = self.store.kv_set("slots", &self.pool.saved()) {
            tracing::error!("couldn't save the tabs: {e:#}");
        }
    }

    /// The tab was closed.
    pub fn forget_tab(&self, tab: i64) {
        if self.pool.remove(tab) {
            self.save_slots();
        }
    }

    /// The page in a tab loaded anew: what it held is gone.
    pub fn page_reloaded(&self, tab: i64, page_id: Option<&str>) {
        if let Some(s) = self.pool.get(tab) {
            let changed = {
                let mut s = lk(&s);
                if s.page_id.as_deref() != page_id {
                    s.page_id = page_id.map(str::to_string);
                    s.forget_page();
                    true
                } else {
                    false
                }
            };
            if changed {
                self.save_slots();
            }
        }
    }

    /// Where a tab is, even off the sites; None once it's closed.
    pub(crate) async fn tab_info(&self, tab: i64) -> RunResult<Option<Value>> {
        let v = self.cmd("get", Value::Null, 10.0, Some(tab)).await?;
        Ok(if v.is_object() { Some(v) } else { None })
    }

    /// Brings the pool in line with Firefox: drops closed tabs, adopts the pool's tabs after a
    /// restart (still hot when they show the same page as before).
    pub(crate) async fn refresh_pool(&self) -> RunResult<Vec<Value>> {
        let tabs = self.cmd("tabs", Value::Null, 10.0, None).await?;
        let tabs: Vec<Value> = tabs.as_array().cloned().unwrap_or_default();
        let id_of = |t: &Value| t.get("id").and_then(Value::as_i64);
        let by_id = |id: i64| tabs.iter().find(|t| id_of(t) == Some(id));
        let mut elsewhere: Vec<(i64, Value)> = Vec::new();
        for s in self.pool.all() {
            let tid = lk(&s).tab_id;
            if by_id(tid).is_some() {
                continue;
            }
            // Not on a site right now: still loading, on Google's sign-in page, or closed.
            match self.tab_info(tid).await? {
                None => {
                    self.pool.remove(tid);
                }
                Some(info) => elsewhere.push((tid, info)),
            }
        }
        let saved = self
            .store
            .kv("slots")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        for t in &tabs {
            let Some(tid) = id_of(t) else { continue };
            if self.pool.get(tid).is_some() || jardin_core::json::truthy(t.get("discarded")) {
                continue;
            }
            let Ok(st) = self.cmd("status", Value::Null, 5.0, Some(tid)).await else {
                continue;
            };
            if st.get("slot").and_then(Value::as_str) != Some(self.pool.id.as_str()) {
                continue; // a tab you opened yourself; leave it alone
            }
            let provider = match t
                .get("provider")
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())
            {
                Some(p) => p.to_string(),
                None => self.providers.of_url(url_of(t).as_deref()).id().to_string(),
            };
            let mut s = Slot::new(tid, &provider);
            s.window_id = t.get("windowId").and_then(Value::as_i64);
            if let Some(old) = saved
                .get(&tid.to_string())
                .and_then(|v| serde_json::from_value::<SavedSlot>(v.clone()).ok())
            {
                if old.page_id.as_deref() == st.get("pageId").and_then(Value::as_str) {
                    s.restore(old); // same page as before the restart: still hot
                }
            }
            self.pool.insert(s);
        }
        for s in self.pool.all() {
            let tid = lk(&s).tab_id;
            let Some(t) = by_id(tid) else {
                let mut g = lk(&s);
                g.ready = false;
                if let Some(url) = elsewhere
                    .iter()
                    .find(|(id, _)| *id == tid)
                    .and_then(|(_, i)| url_of(i))
                {
                    g.url = Some(url);
                }
                continue;
            };
            {
                let mut g = lk(&s);
                g.window_id = t.get("windowId").and_then(Value::as_i64);
                g.url = url_of(t);
                if jardin_core::json::truthy(t.get("discarded")) {
                    g.ready = false;
                    g.page_id = None;
                    g.forget_page();
                    continue;
                }
            }
            match self.cmd("status", Value::Null, 5.0, Some(tid)).await {
                Ok(st) => lk(&s).observe(&st),
                Err(_) => lk(&s).ready = false,
            }
        }
        self.save_slots();
        Ok(tabs)
    }

    /// Opens a new tab of this site, in the pool's window.
    pub(crate) async fn open_slot(
        &self,
        cfg: &RunnerSettings,
        p: &dyn Provider,
    ) -> RunResult<SlotRef> {
        let any_url = self.pool.of(p.id()).iter().find_map(|s| {
            let s = lk(s);
            s.url
                .clone()
                .filter(|u| account_of(Some(u)).is_some() || p.on_chat_page(Some(u)))
        });
        let url = p.target_url(any_url.as_deref(), cfg);
        let window = self.pool.window_id();
        self.set_state("running", &format!("Opening a {} tab", p.noun()));
        let opened = self
            .cmd("open", json!({"url": url, "windowId": window}), 15.0, None)
            .await?;
        let tid = opened.get("id").and_then(Value::as_i64).ok_or_else(|| {
            RunError::new(
                Kind::Page,
                "The extension opened a tab but didn't say which",
            )
        })?;
        let mut s = Slot::new(tid, p.id());
        s.window_id = opened.get("windowId").and_then(Value::as_i64);
        s.opened_at = self.now();
        let s = self.pool.insert(s);
        self.save_slots();
        Ok(s)
    }

    /// The tab to run this chat in: the one holding it, a free one, a new one or the least
    /// recently used.
    pub(crate) async fn acquire(
        &self,
        chat_id: &str,
        cfg: &RunnerSettings,
        p: &dyn Provider,
    ) -> RunResult<SlotRef> {
        self.refresh_pool().await?;
        self.trim_pool(chat_id, cfg).await;
        let slots = self.pool.of(p.id());
        let snap: Vec<Slot> = slots.iter().map(|s| lk(s).clone()).collect();
        if let Some(i) = snap
            .iter()
            .position(|s| s.chat_id.as_deref() == Some(chat_id) && !s.dirty && s.ready)
        {
            return Ok(slots[i].clone());
        }
        let oldest = |pred: &dyn Fn(&Slot) -> bool| {
            snap.iter()
                .enumerate()
                .filter(|(_, s)| pred(s))
                .min_by(|a, b| a.1.last_used.total_cmp(&b.1.last_used))
                .map(|(i, _)| slots[i].clone())
        };
        if let Some(free) = oldest(&|s| s.ready && s.chat_id.is_none()) {
            return Ok(free);
        }
        let max = p.max_tabs(cfg);
        if let Some(i) = snap.iter().position(|s| !s.ready) {
            if snap.len() >= max || !snap.iter().any(|s| s.ready) {
                return Ok(slots[i].clone()); // wait for the one that's loading instead of opening more
            }
        }
        if snap.len() < max {
            return self.open_slot(cfg, p).await;
        }
        match oldest(&|s| s.ready) {
            Some(s) => Ok(s),
            None => self.open_slot(cfg, p).await,
        }
    }

    /// Closes the least recently used tabs while a site has more than it should (after its
    /// number was lowered, say). The tab holding `keep_chat` goes last.
    pub(crate) async fn trim_pool(&self, keep_chat: &str, cfg: &RunnerSettings) {
        for p in self.providers.all() {
            let limit = p.max_tabs(cfg);
            loop {
                let mine = self.pool.of(p.id());
                if mine.len() <= limit {
                    break;
                }
                let key = |s: &SlotRef| {
                    let s = lk(s);
                    (
                        s.chat_id.as_deref() == Some(keep_chat),
                        s.ready,
                        s.last_used,
                    )
                };
                let victim = mine
                    .iter()
                    .min_by(|a, b| {
                        let (ka, kb) = (key(a), key(b));
                        (ka.0, ka.1).cmp(&(kb.0, kb.1)).then(ka.2.total_cmp(&kb.2))
                    })
                    .cloned();
                let Some(victim) = victim else { break };
                let tid = lk(&victim).tab_id;
                let _ = self.cmd("close", Value::Null, 10.0, Some(tid)).await;
                self.pool.remove(tid);
            }
        }
        self.save_slots();
    }

    /// Makes a tab ready for a run: on the site's chat page, on the right account, signed in,
    /// its page answering; marks it as the pool's.
    pub(crate) async fn ensure_ready(&self, s: &SlotRef, cfg: &RunnerSettings) -> RunResult<Value> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let p = self.provider(&provider);
        let tabs = self.cmd("tabs", Value::Null, 10.0, None).await?;
        let mut t = tabs.as_array().and_then(|a| {
            a.iter()
                .find(|t| t.get("id").and_then(Value::as_i64) == Some(tid))
                .cloned()
        });
        if t.is_none() {
            let Some(info) = self.tab_info(tid).await? else {
                self.forget_tab(tid);
                return Err(closed(&*p));
            };
            let url = url_of(&info).unwrap_or_default();
            if is_sign_in(Some(&url)) {
                return Err(sign_in_error(Some(&url), &*p, cfg));
            }
            let loading = info.get("status").and_then(Value::as_str) == Some("loading");
            if url.starts_with("about:") || url.starts_with("moz-extension:") || loading {
                return self.wait_ready(s, 60.0).await;
            }
            t = Some(info); // somewhere else entirely: brought back below
        }
        let t = t.unwrap_or(Value::Null);
        let url = url_of(&t);
        let want = wanted_account(cfg, &*p);
        let wrong_account = want
            .as_deref()
            .is_some_and(|w| !same_account(account_of(url.as_deref()).as_deref(), Some(w)));
        if jardin_core::json::truthy(t.get("discarded"))
            || !p.on_chat_page(url.as_deref())
            || wrong_account
        {
            self.cmd(
                "load",
                json!({"url": p.target_url(url.as_deref(), cfg)}),
                15.0,
                Some(tid),
            )
            .await?;
            {
                let mut g = lk(s);
                g.page_id = None;
                g.forget_page();
            }
            self.sleep(1.5).await;
        }
        let st = self.wait_ready(s, 60.0).await?;
        if let Some(want) = &want {
            // Google opens another account in place of one that isn't signed in: never run there.
            if let Some(info) = self.tab_info(tid).await? {
                let got = account_of(url_of(&info).as_deref());
                if let Some(got) = got.filter(|g| !same_account(Some(g), Some(want))) {
                    let who = match active_account(cfg) {
                        Some(a) => format!("{} (account {})", a.label, a.n),
                        None => format!("account {}", want.rsplit('/').next().unwrap_or("")),
                    };
                    return Err(RunError::new(
                        Kind::Tab,
                        format!(
                            "{} opened {got} instead of {who}: sign that account in to Google in Firefox, or choose another one (Settings › Accounts, or the status pill)",
                            capitalized(p.label())
                        ),
                    ));
                }
            }
        }
        self.cmd("mark", json!({"slot": self.pool.id}), 5.0, Some(tid))
            .await?;
        Ok(st)
    }

    /// Waits for a tab's page to be ready (its message box there), up to `seconds`.
    pub(crate) async fn wait_ready(&self, s: &SlotRef, seconds: f64) -> RunResult<Value> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let p = self.provider(&provider);
        let end = self.now() + seconds;
        let mut last = "no answer from the page".to_string();
        let mut silent_since: Option<f64> = None;
        let mut reloaded = false;
        while self.now() < end {
            match self.cmd("status", Value::Null, 8.0, Some(tid)).await {
                Ok(st) => {
                    lk(s).observe(&st);
                    if jardin_core::json::truthy(st.get("ready")) {
                        return Ok(st);
                    }
                    last = "the message box isn't there yet".into();
                    silent_since = None;
                }
                Err(e) => {
                    last = e.message;
                    let Some(info) = self.tab_info(tid).await? else {
                        self.forget_tab(tid);
                        return Err(closed(&*p));
                    };
                    let url = url_of(&info);
                    if is_sign_in(url.as_deref()) {
                        return Err(sign_in_error(url.as_deref(), &*p, &self.config()));
                    }
                    // Loaded, but the extension doesn't answer: Firefox's own error page ("Unable
                    // to connect"), e.g. after a reload while the wifi was down. Nothing there
                    // ever answers, and nothing else reloads it, so reload it here: once per wait,
                    // which brings the site back as soon as the connection is.
                    if info.get("status").and_then(Value::as_str) == Some("complete") {
                        let since = *silent_since.get_or_insert(self.now());
                        if self.now() - since > 6.0 && !reloaded {
                            tracing::warn!(
                                "tab {tid} shows no {} page (Firefox's error page?); reloading it",
                                p.noun()
                            );
                            let target = p.target_url(url.as_deref(), &self.config());
                            self.cmd("load", json!({"url": target}), 15.0, Some(tid))
                                .await?;
                            {
                                let mut g = lk(s);
                                g.page_id = None;
                                g.forget_page();
                            }
                            reloaded = true;
                            silent_since = None;
                            last = format!(
                                "the tab showed no {} page (no connection?) and was reloaded",
                                p.noun()
                            );
                        }
                    }
                }
            }
            self.sleep(1.0).await;
        }
        Err(RunError::new(
            Kind::Tab,
            format!(
                "The {} page didn't become ready within {}s ({last}). Check the tab: are you signed in?",
                p.noun(),
                fmt_secs(seconds)
            ),
        ))
    }

    /// Reloads a tab, after its site failed repeatedly in it.
    pub(crate) async fn reload(&self, s: &SlotRef, cfg: &RunnerSettings) -> RunResult<()> {
        let (tid, provider, url) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone(), g.url.clone())
        };
        let p = self.provider(&provider);
        self.set_state(
            "running",
            &format!("Reloading the {} tab after repeated failures", p.noun()),
        );
        self.cmd(
            "load",
            json!({"url": p.target_url(url.as_deref(), cfg)}),
            15.0,
            Some(tid),
        )
        .await?;
        {
            let mut g = lk(s);
            g.page_id = None;
            g.forget_page();
        }
        self.sleep(2.0).await;
        self.wait_ready(s, 60.0).await?;
        Ok(())
    }

    /// Turns Temporary chat on, and checks it (unless Settings › Runner trusts the page).
    pub(crate) async fn ensure_temporary(
        &self,
        s: &SlotRef,
        cfg: &RunnerSettings,
    ) -> RunResult<()> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let p = self.provider(&provider);
        let r = self
            .cmd("ensureTemporary", json!({"click": true}), 15.0, Some(tid))
            .await?;
        let state = r
            .get("state")
            .map(py::py_str)
            .unwrap_or_else(|| "unknown".into());
        lk(s).temporary = state.clone();
        if cfg.temporary != "require" || state == "on" {
            return Ok(());
        }
        if state == "off" {
            return Err(RunError::new(
                Kind::Page,
                format!(
                    "Temporary chat is off in {} and clicking it didn't turn it on",
                    p.label()
                ),
            ));
        }
        Err(RunError::new(
            Kind::Config,
            format!(
                "Couldn't confirm that Temporary chat is on: no Temporary chat control was recognised on the page. Turn it on in the {} tab and set 'Temporary chat' to 'Trust the page' in Settings › Runner, or run Diagnostics and share the result so the detection can be fixed.",
                p.noun()
            ),
        ))
    }

    /// Applies a chat's settings in the tab. A fresh Temporary chat always gets the full pass,
    /// so nothing the site reset slips through; a continued chat only when its settings changed,
    /// except on a site that switches the model by itself, where every turn gets it and the
    /// page says which mode it left on.
    pub(crate) async fn apply_settings(
        &self,
        s: &SlotRef,
        settings: &Map<String, Value>,
        fresh: bool,
        cfg: &RunnerSettings,
    ) -> RunResult<Applied> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let p = self.provider(&provider);
        let every_turn = p.features().switches_model;
        let rs = p.run_settings(settings, cfg, &*self.functions)?;
        let hash = hex::encode(Sha256::digest(py::dumps_sorted(&rs.payload).as_bytes()));
        {
            let g = lk(s);
            if !fresh
                && !every_turn
                && g.settings_hash.as_deref() == Some(hash.as_str())
                && g.settings_page == g.page_id
            {
                return Ok(Applied {
                    warnings: rs.warnings,
                    mode: None,
                });
            }
        }
        let r = self.cmd("apply", rs.payload, 180.0, Some(tid)).await?;
        let mode = match r
            .get("mode")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
        {
            Some(m) => Some(m.to_string()),
            None if every_turn => {
                return Err(RunError::new(
                    Kind::Page,
                    format!(
                        "The {} tab didn't say which mode it is in, so a switch couldn't be noticed",
                        p.noun()
                    ),
                ));
            }
            None => None,
        };
        {
            let mut g = lk(s);
            g.settings_hash = Some(hash);
            g.settings_page = g.page_id.clone();
        }
        let mut warnings = rs.warnings;
        warnings.extend(
            r.get("warnings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(py::py_str),
        );
        Ok(Applied { warnings, mode })
    }
}

/// What applying a chat's settings left: warnings for the answer and, on a site that switches
/// the model by itself, the mode as its page names it, which the run is checked against.
pub(crate) struct Applied {
    pub warnings: Vec<String>,
    pub mode: Option<String>,
}

/// Seconds as Python's `{s:g}`: 60 -> "60", 2.5 -> "2.5".
pub(crate) fn fmt_secs(s: f64) -> String {
    let t = format!("{s}");
    t.strip_suffix(".0").map(str::to_string).unwrap_or(t)
}
