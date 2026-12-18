//! The browser and its sessions: one Chromium for every chat, one private browser context
//! (cookies, storage, tabs) per chat, closed after it sits idle.
//!
//! Chromium is started with the first page a chat opens and stopped when no chat has a
//! session any more, or started again when a setting it was started with changes. The
//! events it sends (new tabs, closed tabs, dialogs, loading) are handled by one task per
//! browser, which keeps each [`Session`]'s list of tabs current.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use chromiumoxide_cdp::cdp::browser_protocol::browser::{
    SetDownloadBehaviorBehavior, SetDownloadBehaviorParams,
};
use chromiumoxide_cdp::cdp::browser_protocol::emulation::{
    SetDeviceMetricsOverrideParams, SetUserAgentOverrideParams,
};
use chromiumoxide_cdp::cdp::browser_protocol::network::{
    EnableParams as NetworkEnable, SetBypassServiceWorkerParams,
};
use chromiumoxide_cdp::cdp::browser_protocol::page::{
    AddScriptToEvaluateOnNewDocumentParams, EnableParams as PageEnable,
    HandleJavaScriptDialogParams, SetLifecycleEventsEnabledParams,
};
use chromiumoxide_cdp::cdp::browser_protocol::target::{
    CreateBrowserContextParams, CreateTargetParams, DisposeBrowserContextParams,
    SetAutoAttachParams, SetDiscoverTargetsParams,
};
use chromiumoxide_cdp::cdp::js_protocol::runtime::RunIfWaitingForDebuggerParams;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::cdp::{Cdp, Event};
use super::chromium::{self, Chromium, LaunchOptions, Xvfb};
use super::guard::{Guard, GuardProxy, Upstream};
use super::page::Page;
use super::snapshot::NO_SERVICE_WORKERS_JS;
use crate::pyfmt;
use crate::toolset::{Settings, ToolError};

/// What the browser was started with; a change restarts it.
#[derive(Debug, Clone, PartialEq)]
struct LaunchKey {
    display: String,
    sandbox: bool,
    proxy: String,
    block_private: bool,
    window: Option<(u32, u32)>,
}

/// What a chat's context was made with; a change makes a new one.
#[derive(Debug, Clone, PartialEq)]
struct ContextKey {
    viewport: (u32, u32),
    block_private: bool,
    user_agent: String,
}

fn viewport(s: &Settings) -> (u32, u32) {
    (
        s.num("viewport_width").max(1.0) as u32,
        s.num("viewport_height").max(1.0) as u32,
    )
}

impl LaunchKey {
    fn of(s: &Settings) -> Self {
        let display = s.text("display");
        let window = (display == "virtual").then(|| viewport(s));
        Self {
            display,
            sandbox: s.flag("chromium_sandbox"),
            proxy: s.text("proxy"),
            block_private: s.flag("block_private"),
            window,
        }
    }
}

impl ContextKey {
    fn of(s: &Settings) -> Self {
        Self {
            viewport: viewport(s),
            block_private: s.flag("block_private"),
            user_agent: s.text("user_agent"),
        }
    }
}

/// A chat's browser context and its tabs.
pub struct Session {
    pub context_id: String,
    key: ContextKey,
    user_agent: String,
    /// One step at a time.
    pub lock: tokio::sync::Mutex<()>,
    state: Mutex<SessionState>,
}

struct SessionState {
    pages: Vec<Arc<Page>>,
    current: Option<Arc<Page>>,
    /// Dialogs, popups and closed tabs since the last step.
    events: Vec<String>,
    last_used: Instant,
}

impl Session {
    fn st(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn touch(&self) {
        self.st().last_used = Instant::now();
    }

    pub fn current(&self) -> Option<Arc<Page>> {
        self.st().current.clone()
    }

    pub fn set_current(&self, page: Arc<Page>) {
        self.st().current = Some(page);
    }

    pub fn pages(&self) -> Vec<Arc<Page>> {
        self.st().pages.clone()
    }

    pub fn take_events(&self) -> Vec<String> {
        std::mem::take(&mut self.st().events)
    }

    pub fn clear_events(&self) {
        self.st().events.clear();
    }

    pub fn push_event(&self, e: String) {
        self.st().events.push(e);
    }

    fn add_page(&self, page: Arc<Page>) {
        let mut st = self.st();
        if st.current.is_some() {
            let url = page.url();
            let url = if url.is_empty() {
                "loading".to_string()
            } else {
                url
            };
            st.events
                .push(format!("a new tab opened: {url} (now the current tab)"));
        }
        st.pages.push(page.clone());
        st.current = Some(page);
    }

    /// A tab went away: the current one becomes the last one left.
    pub fn remove_page(&self, target_id: &str) {
        let mut st = self.st();
        st.pages.retain(|p| p.target_id != target_id);
        if st
            .current
            .as_ref()
            .is_some_and(|p| p.target_id == target_id)
        {
            st.current = st.pages.last().cloned();
        }
    }
}

/// Who owns what, for the event task: contexts to sessions, CDP sessions to pages.
#[derive(Default)]
struct Registry {
    inner: Mutex<RegistryInner>,
}

#[derive(Default)]
struct RegistryInner {
    contexts: HashMap<String, Weak<Session>>,
    /// By CDP session id.
    pages: HashMap<String, (Arc<Page>, Weak<Session>)>,
    /// Pages someone is waiting for, by target id.
    waiting: HashMap<String, oneshot::Sender<Arc<Page>>>,
    ready: HashMap<String, Arc<Page>>,
}

impl Registry {
    fn lock(&self) -> std::sync::MutexGuard<'_, RegistryInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A running browser.
struct Running {
    chromium: Chromium,
    key: LaunchKey,
    registry: Arc<Registry>,
    events: tokio::task::JoinHandle<()>,
    user_agent: String,
    /// How it was started (its sandbox), and its display.
    note: String,
    display: Option<String>,
    // Dropped with the browser, in this order: the proxy, the display, the profile.
    _proxy: Option<GuardProxy>,
    _xvfb: Option<Xvfb>,
    _profile: tempfile::TempDir,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    sessions: HashMap<String, Arc<Session>>,
    janitor: Option<tokio::task::JoinHandle<()>>,
    idle: Duration,
}

/// What `status()` reports, kept apart so a status never waits for a browser starting.
#[derive(Default, Clone)]
pub struct Info {
    pub running: bool,
    pub sessions: usize,
    pub display: Option<String>,
    pub note: String,
}

/// Every chat's browser session. Owned by the browser toolset.
pub struct Browsers {
    dir: PathBuf,
    /// The Chromium to run, when not the one [`chromium::find`] finds (tests).
    exe: Option<PathBuf>,
    pub guard: Arc<Guard>,
    state: tokio::sync::Mutex<State>,
    info: Mutex<Info>,
    me: Weak<Browsers>,
}

/// Chrome's usual user agent for this version. Headless Chromium calls itself
/// "HeadlessChrome", which many sites answer with an error page.
fn normal_agent(product: &str) -> String {
    let version = product.rsplit('/').next().unwrap_or("0");
    let major = version
        .split('.')
        .next()
        .filter(|m| !m.is_empty())
        .unwrap_or("0");
    format!(
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
    )
}

fn first_line(e: &str) -> String {
    pyfmt::take_chars(e.lines().next().unwrap_or(""), 120).to_string()
}

impl Browsers {
    /// `dir` holds the browser's own HOME and its profiles (`<data>/browser`).
    pub fn new(dir: PathBuf, exe: Option<PathBuf>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            dir,
            exe,
            guard: Arc::new(Guard::new()),
            state: tokio::sync::Mutex::new(State::default()),
            info: Mutex::new(Info::default()),
            me: me.clone(),
        })
    }

    pub fn info(&self) -> Info {
        self.info.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn update_info(&self, st: &State, note: Option<String>, display: Option<Option<String>>) {
        let mut i = self.info.lock().unwrap_or_else(|p| p.into_inner());
        i.running = st.running.is_some();
        i.sessions = st.sessions.len();
        if let Some(n) = note {
            i.note = n;
        }
        if let Some(d) = display {
            i.display = d;
        }
    }

    fn private_dir(&self, name: &str) -> Result<PathBuf, ToolError> {
        use std::os::unix::fs::DirBuilderExt;
        let d = self.dir.join(name);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&d)
            .map_err(|e| ToolError::os(&e, &d.display().to_string()))?;
        Ok(d)
    }

    /// The chat's session, starting the browser or making the context as needed.
    pub async fn session(&self, chat_id: &str, s: &Settings) -> Result<Arc<Session>, ToolError> {
        let mut st = self.state.lock().await;
        st.idle = Duration::from_secs_f64((s.num("idle_minutes") * 60.0).max(60.0));
        let key = LaunchKey::of(s);
        let stale = match st.running.as_mut() {
            None => true,
            Some(r) => !r.chromium.alive() || r.key != key,
        };
        if stale {
            self.stop(&mut st).await;
            let running = self.launch(s, key).await?;
            let (note, display) = (running.note.clone(), running.display.clone());
            st.running = Some(running);
            self.update_info(&st, Some(note), Some(display));
        }
        if st.janitor.as_ref().is_none_or(|j| j.is_finished()) {
            let me = self.me.clone();
            st.janitor = Some(tokio::spawn(async move { janitor(me).await }));
        }
        let ckey = ContextKey::of(s);
        let existing = st
            .sessions
            .get(chat_id)
            .filter(|sess| sess.key == ckey)
            .cloned();
        let sess = match existing {
            Some(sess) => sess,
            None => {
                if let Some(old) = st.sessions.remove(chat_id) {
                    self.dispose(&st, &old).await;
                }
                let sess = self.new_session(&st, ckey).await?;
                st.sessions.insert(chat_id.to_string(), sess.clone());
                sess
            }
        };
        sess.touch();
        self.update_info(&st, None, None);
        Ok(sess)
    }

    async fn launch(&self, s: &Settings, key: LaunchKey) -> Result<Running, ToolError> {
        let exe = self
            .exe
            .clone()
            .or_else(chromium::find)
            .ok_or_else(|| ToolError::runtime(not_found()))?;
        let home = self.private_dir("home")?;
        let root = self.private_dir("profiles")?;
        let profile = tempfile::Builder::new()
            .prefix("chromium-")
            .tempdir_in(&root)
            .map_err(|e| ToolError::runtime(e.to_string()))?;
        let (w, h) = viewport(s);
        let xvfb = if key.display == "virtual" {
            Some(
                chromium::start_xvfb(w, h + 100, profile.path())
                    .await
                    .map_err(ToolError::runtime)?,
            )
        } else {
            None
        };
        let user_proxy = s.text("proxy");
        let proxy = if key.block_private {
            let upstream = if user_proxy.trim().is_empty() {
                None
            } else {
                Some(Upstream::parse(&user_proxy).map_err(ToolError::runtime)?)
            };
            Some(
                GuardProxy::start(self.guard.clone(), upstream)
                    .await
                    .map_err(|e| {
                        ToolError::runtime(format!("couldn't start the guard proxy: {e}"))
                    })?,
            )
        } else {
            None
        };
        let proxy_arg = match &proxy {
            Some(p) => Some((format!("http://{}", p.addr()), true)),
            None if !user_proxy.trim().is_empty() => Some((user_proxy.trim().to_string(), false)),
            None => None,
        };
        let profile_dir = profile.path().join("profile");
        let mut opts = LaunchOptions {
            exe: &exe,
            headless: xvfb.is_none(),
            sandbox: key.sandbox,
            window: (w, h),
            display: xvfb
                .as_ref()
                .map(|x| (x.display.as_str(), x.xauthority.as_path())),
            proxy: proxy_arg,
            profile: &profile_dir,
            home: &home,
        };
        let (chromium, events, note) = match chromium::launch(&opts).await {
            Ok((c, e)) => {
                let note = if key.sandbox {
                    "Chromium's sandbox is on"
                } else {
                    "Chromium's sandbox is off (setting)"
                };
                (c, e, note.to_string())
            }
            Err(e) if key.sandbox => {
                opts.sandbox = false;
                let (c, ev) = chromium::launch(&opts)
                    .await
                    .map_err(|e2| ToolError::error(format!("BrowserType.launch: {e2}")))?;
                (
                    c,
                    ev,
                    format!(
                        "Chromium's sandbox couldn't start ({}), so it runs without it",
                        first_line(&e)
                    ),
                )
            }
            Err(e) => return Err(ToolError::error(format!("BrowserType.launch: {e}"))),
        };
        let registry = Arc::new(Registry::default());
        let events = tokio::spawn(handle_events(
            chromium.cdp.clone(),
            events,
            registry.clone(),
        ));
        let cdp = chromium.cdp.clone();
        let fail = |e| ToolError::error(format!("BrowserType.launch: {e}"));
        cdp.send(None, SetDiscoverTargetsParams::new(true))
            .await
            .map_err(fail)?;
        let mut attach = SetAutoAttachParams::new(true, true);
        attach.flatten = Some(true);
        cdp.send(None, attach).await.map_err(fail)?;
        let user_agent = normal_agent(&chromium.product);
        let display = xvfb.as_ref().map(|x| x.display.clone());
        Ok(Running {
            chromium,
            key,
            registry,
            events,
            user_agent,
            note,
            display,
            _proxy: proxy,
            _xvfb: xvfb,
            _profile: profile,
        })
    }

    async fn new_session(&self, st: &State, key: ContextKey) -> Result<Arc<Session>, ToolError> {
        let r = st
            .running
            .as_ref()
            .ok_or_else(|| ToolError::runtime("the browser isn't running"))?;
        let cdp = r.chromium.cdp.clone();
        let fail = |e| ToolError::error(format!("Browser.new_context: {e}"));
        let p = CreateBrowserContextParams {
            dispose_on_detach: Some(true),
            ..Default::default()
        };
        let ctx = cdp.send(None, p).await.map_err(fail)?;
        let context_id = ctx
            .get("browserContextId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // Downloads are off.
        let mut d = SetDownloadBehaviorParams::new(SetDownloadBehaviorBehavior::Deny);
        d.browser_context_id = Some(context_id.clone().into());
        cdp.send(None, d).await.map_err(fail)?;
        let user_agent = if key.user_agent.trim().is_empty() {
            r.user_agent.clone()
        } else {
            key.user_agent.clone()
        };
        let sess = Arc::new(Session {
            context_id: context_id.clone(),
            key,
            user_agent,
            lock: tokio::sync::Mutex::new(()),
            state: Mutex::new(SessionState {
                pages: vec![],
                current: None,
                events: vec![],
                last_used: Instant::now(),
            }),
        });
        r.registry
            .lock()
            .contexts
            .insert(context_id, Arc::downgrade(&sess));
        self.new_page_in(r, &sess).await?;
        Ok(sess)
    }

    async fn new_page_in(&self, r: &Running, sess: &Arc<Session>) -> Result<Arc<Page>, ToolError> {
        let cdp = r.chromium.cdp.clone();
        let mut p = CreateTargetParams::new("about:blank");
        p.browser_context_id = Some(sess.context_id.clone().into());
        let t = cdp
            .send(None, p)
            .await
            .map_err(|e| ToolError::error(format!("BrowserContext.new_page: {e}")))?;
        let target = t
            .get("targetId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let rx = {
            let mut reg = r.registry.lock();
            if let Some(page) = reg.ready.remove(&target) {
                return Ok(page);
            }
            let (tx, rx) = oneshot::channel();
            reg.waiting.insert(target.clone(), tx);
            rx
        };
        let page = tokio::time::timeout(Duration::from_secs(15), rx).await;
        r.registry.lock().waiting.remove(&target);
        match page {
            Ok(Ok(p)) => Ok(p),
            _ => Err(ToolError::timeout(
                "BrowserContext.new_page: the new tab didn't come up within 15 s",
            )),
        }
    }

    /// A new tab in the chat's context (it becomes the current one).
    pub async fn new_page(&self, sess: &Arc<Session>) -> Result<Arc<Page>, ToolError> {
        let st = self.state.lock().await;
        let r = st
            .running
            .as_ref()
            .ok_or_else(|| ToolError::runtime("the browser isn't running"))?;
        self.new_page_in(r, sess).await
    }

    async fn dispose(&self, st: &State, sess: &Session) {
        if let Some(r) = st.running.as_ref() {
            let cmd = DisposeBrowserContextParams::new(sess.context_id.clone());
            let _ =
                tokio::time::timeout(Duration::from_secs(10), r.chromium.cdp.send(None, cmd)).await;
            r.registry.lock().contexts.remove(&sess.context_id);
        }
    }

    /// Closes a chat's session (and the browser, if it was the last).
    pub async fn close_session(&self, chat_id: &str) -> bool {
        let mut st = self.state.lock().await;
        let closed = match st.sessions.remove(chat_id) {
            Some(sess) => {
                self.dispose(&st, &sess).await;
                true
            }
            None => false,
        };
        if st.sessions.is_empty() {
            self.stop(&mut st).await;
        }
        self.update_info(&st, None, None);
        closed
    }

    async fn stop(&self, st: &mut State) {
        for (_, sess) in st.sessions.drain() {
            if let Some(r) = st.running.as_ref() {
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    r.chromium.cdp.send(
                        None,
                        DisposeBrowserContextParams::new(sess.context_id.clone()),
                    ),
                )
                .await;
            }
        }
        if let Some(r) = st.running.take() {
            r.events.abort();
            r.chromium.close().await;
        }
        self.update_info(st, None, Some(None));
    }

    /// Stops everything (the server is stopping).
    pub async fn shutdown(&self) {
        let mut st = self.state.lock().await;
        self.stop(&mut st).await;
        if let Some(j) = st.janitor.take() {
            j.abort();
        }
    }

    /// Closes sessions idle for longer than the setting, and the browser when none is left.
    async fn sweep(&self) -> bool {
        let mut st = self.state.lock().await;
        let idle = st.idle;
        let stale: Vec<String> = st
            .sessions
            .iter()
            .filter(|(_, s)| s.st().last_used.elapsed() > idle && s.lock.try_lock().is_ok())
            .map(|(k, _)| k.clone())
            .collect();
        for chat in stale {
            if let Some(sess) = st.sessions.remove(&chat) {
                self.dispose(&st, &sess).await;
            }
        }
        if st.sessions.is_empty() && st.running.is_some() {
            self.stop(&mut st).await;
        }
        self.update_info(&st, None, None);
        st.running.is_some() || !st.sessions.is_empty()
    }
}

fn not_found() -> String {
    "Chromium wasn't found; set JARDIN_BROWSERS (a Playwright browsers folder) or JARDIN_CHROMIUM, \
     or run the server from the Nix package"
        .into()
}

impl Browsers {
    /// Why the browser can't start here, if it can't.
    pub fn chromium_missing(&self) -> Option<String> {
        (self.exe.is_none() && chromium::find().is_none()).then(not_found)
    }
}

async fn janitor(me: Weak<Browsers>) {
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let Some(b) = me.upgrade() else { return };
        if !b.sweep().await {
            return;
        }
    }
}

/// Sets a new tab up before it runs anything: its viewport and user agent, no service
/// workers, lifecycle events; then lets it go.
async fn set_up(cdp: Arc<Cdp>, page: Arc<Page>, sess: Arc<Session>, registry: Arc<Registry>) {
    let sid = Some(page.session_id.as_str());
    let (w, h) = page.viewport;
    let mut ua = SetUserAgentOverrideParams::new(sess.user_agent.clone());
    ua.accept_language = Some("en-US".into());
    let _ = futures::join!(
        cdp.send(sid, PageEnable::default()),
        cdp.send(sid, SetLifecycleEventsEnabledParams::new(true)),
        cdp.send(sid, NetworkEnable::default()),
        cdp.send(sid, SetBypassServiceWorkerParams::new(true)),
        cdp.send(
            sid,
            SetDeviceMetricsOverrideParams::new(w as i64, h as i64, 1.0, false)
        ),
        cdp.send(sid, ua),
        cdp.send(
            sid,
            AddScriptToEvaluateOnNewDocumentParams::new(NO_SERVICE_WORKERS_JS)
        ),
    );
    let _ = cdp
        .send(sid, RunIfWaitingForDebuggerParams::default())
        .await;
    sess.add_page(page.clone());
    let mut reg = registry.lock();
    match reg.waiting.remove(&page.target_id) {
        Some(tx) => {
            let _ = tx.send(page);
        }
        None => {
            reg.ready.insert(page.target_id.clone(), page);
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Keeps sessions and pages current with what the browser reports.
async fn handle_events(
    cdp: Arc<Cdp>,
    mut events: mpsc::UnboundedReceiver<Event>,
    registry: Arc<Registry>,
) {
    while let Some(ev) = events.recv().await {
        let p = &ev.params;
        match (ev.method.as_str(), ev.session.as_deref()) {
            ("Target.attachedToTarget", _) => {
                let sid = s(p, "sessionId").to_string();
                let info = p.get("targetInfo").cloned().unwrap_or(Value::Null);
                let sess = registry
                    .lock()
                    .contexts
                    .get(s(&info, "browserContextId"))
                    .and_then(Weak::upgrade);
                match (s(&info, "type"), sess) {
                    ("page", Some(sess)) => {
                        let page = Page::new(
                            s(&info, "targetId"),
                            &sid,
                            cdp.clone(),
                            sess.key.viewport,
                            s(&info, "url"),
                        );
                        registry
                            .lock()
                            .pages
                            .insert(sid, (page.clone(), Arc::downgrade(&sess)));
                        tokio::spawn(set_up(cdp.clone(), page, sess, registry.clone()));
                    }
                    _ => {
                        // Not one of ours to drive (a worker, the startup tab): let it run.
                        let cdp = cdp.clone();
                        tokio::spawn(async move {
                            let _ = cdp
                                .send(Some(&sid), RunIfWaitingForDebuggerParams::default())
                                .await;
                            let _ = cdp
                                .call(None, "Target.detachFromTarget", json!({"sessionId": sid}))
                                .await;
                        });
                    }
                }
            }
            ("Target.detachedFromTarget", _) => {
                let gone = {
                    let mut reg = registry.lock();
                    let gone = reg.pages.remove(s(p, "sessionId"));
                    if let Some((page, _)) = &gone {
                        reg.ready.remove(&page.target_id);
                    }
                    gone
                };
                if let Some((page, sess)) = gone {
                    page.mark_closed();
                    if let Some(sess) = sess.upgrade() {
                        sess.remove_page(&page.target_id);
                    }
                }
            }
            ("Target.targetDestroyed", _) => {
                let target = s(p, "targetId");
                let gone: Vec<(Arc<Page>, Weak<Session>)> = registry
                    .lock()
                    .pages
                    .values()
                    .filter(|(pg, _)| pg.target_id == target)
                    .cloned()
                    .collect();
                for (page, sess) in gone {
                    page.mark_closed();
                    if let Some(sess) = sess.upgrade() {
                        sess.remove_page(target);
                    }
                }
            }
            ("Target.targetInfoChanged", _) => {
                let info = p.get("targetInfo").cloned().unwrap_or(Value::Null);
                let target = s(&info, "targetId");
                for (page, _) in registry
                    .lock()
                    .pages
                    .values()
                    .filter(|(pg, _)| pg.target_id == target)
                {
                    page.set_url(s(&info, "url"));
                }
            }
            (method, Some(sid)) => {
                let Some((page, sess)) = registry.lock().pages.get(sid).cloned() else {
                    continue;
                };
                let main = |frame: &str| frame == page.target_id;
                match method {
                    "Page.javascriptDialogOpening" => {
                        if let Some(sess) = sess.upgrade() {
                            let msg = pyfmt::take_chars(s(p, "message"), 300).to_string();
                            sess.push_event(format!(
                                "the page showed a {} dialog: {} (accepted)",
                                s(p, "type"),
                                pyfmt::repr_str(&msg)
                            ));
                        }
                        let cdp = cdp.clone();
                        let sid = sid.to_string();
                        tokio::spawn(async move {
                            let _ = cdp
                                .send(Some(&sid), HandleJavaScriptDialogParams::new(true))
                                .await;
                        });
                    }
                    "Page.lifecycleEvent" if main(s(p, "frameId")) => page.lifecycle(s(p, "name")),
                    "Page.frameStartedLoading" if main(s(p, "frameId")) => page.started_loading(),
                    "Page.frameStoppedLoading" if main(s(p, "frameId")) => page.stopped_loading(),
                    "Page.frameNavigated" => {
                        let f = p.get("frame").cloned().unwrap_or(Value::Null);
                        if f.get("parentId").is_none() {
                            page.set_url(&format!("{}{}", s(&f, "url"), s(&f, "urlFragment")));
                        }
                    }
                    "Page.navigatedWithinDocument" if main(s(p, "frameId")) => {
                        page.set_url(s(p, "url"))
                    }
                    "Network.responseReceived"
                        if s(p, "type") == "Document" && main(s(p, "frameId")) =>
                    {
                        if let Some(status) = p
                            .get("response")
                            .and_then(|r| r.get("status"))
                            .and_then(Value::as_f64)
                        {
                            page.set_status(s(p, "loaderId"), status as i64);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The folder for the browser's own HOME and profiles.
pub fn dir(data: &Path) -> PathBuf {
    data.join("browser")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agents() {
        let ua = normal_agent("HeadlessChrome/158.0.8127.88");
        assert_eq!(
            ua,
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36"
        );
        assert!(!ua.contains("Headless"));
    }
}
