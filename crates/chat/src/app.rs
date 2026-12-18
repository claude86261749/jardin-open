//! The chat side as one piece: the store, the runner, skills, batches and what they push to the
//! UI, put together for the server.

use std::sync::Arc;

use jardin_bridge::Bridge;
use jardin_core::config::ConfigSource;
use jardin_core::events::UiHub;
use jardin_core::files::FileSink;
use jardin_core::functions::FunctionHost;
use jardin_core::paths::Paths;
use jardin_core::time::{Clock, SystemClock};
use jardin_store::Db;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use crate::extension::Extension;
use crate::provider::Providers;
use crate::runner::{Deps, Runner};
use crate::settings::RunnerSettings;
use crate::skills::Skills;
use crate::store::{ChatStore, PublicFile};
use crate::tasks::Tasks;
use crate::ui::{Live, Ui};
use crate::util::{Random, ThreadRandom};

/// The chat side of the server. Made once, with [`ChatApp::new`]; its routes come from
/// [`crate::routes`], its background work from [`ChatApp::run`].
pub struct ChatApp {
    pub(crate) store: ChatStore,
    pub(crate) skills: Skills,
    pub(crate) runner: Arc<Runner>,
    pub(crate) ui: Ui,
    pub(crate) bridge: Bridge,
    pub(crate) functions: Arc<dyn FunctionHost>,
    pub(crate) paths: Paths,
    pub(crate) providers: Providers,
    pub(crate) tasks: Tasks,
    config_tx: watch::Sender<Value>,
}

/// The runner settings for other crates (code sessions, Colab): Settings › Runner over the
/// defaults, as JSON.
struct RunnerConfig {
    store: ChatStore,
}

impl ConfigSource for RunnerConfig {
    fn config(&self) -> Value {
        RunnerSettings::from_stored(self.store.kv("runner").as_ref()).to_json()
    }
}

/// Files from tools and other crates go into the chat file store.
struct ChatFiles {
    store: ChatStore,
}

impl FileSink for ChatFiles {
    fn add(&self, name: &str, mime: &str, data: &[u8], origin: &str) -> anyhow::Result<Value> {
        let added = self.store.file_add(name, mime, data, origin)?;
        let f = self
            .store
            .file(&added.id)?
            .ok_or_else(|| anyhow::anyhow!("the file just stored is gone"))?;
        Ok(serde_json::to_value(PublicFile::from(&f))?)
    }
}

/// The chat file store as a [`FileSink`], before the app exists: the tools need one, and the
/// app needs the tools ([`ChatApp::new`]), so the server makes this first. The same store as
/// [`ChatApp::files_sink`].
pub fn file_sink(db: Db, paths: &Paths) -> anyhow::Result<Arc<dyn FileSink>> {
    Ok(Arc::new(ChatFiles {
        store: ChatStore::new(db, &paths.data, Arc::new(SystemClock))?,
    }))
}

/// The runner settings as a [`ConfigSource`], before the app exists (for the tools' function
/// timeout, code sessions, Colab). The same settings as [`ChatApp::config_source`].
pub fn runner_config(db: Db, paths: &Paths) -> anyhow::Result<Arc<dyn ConfigSource>> {
    Ok(Arc::new(RunnerConfig {
        store: ChatStore::new(db, &paths.data, Arc::new(SystemClock))?,
    }))
}

impl ChatApp {
    /// The chat side on the shared database, the data folder, the UI hub and the extension's
    /// connection.
    pub fn new(
        db: Db,
        paths: Paths,
        ui: UiHub,
        bridge: Bridge,
        functions: Arc<dyn FunctionHost>,
    ) -> anyhow::Result<Arc<Self>> {
        Self::build(
            db,
            paths,
            ui,
            bridge,
            functions,
            Arc::new(SystemClock),
            Arc::new(ThreadRandom),
        )
    }

    /// [`ChatApp::new`] with the clock and randomness chosen (for tests).
    pub fn build(
        db: Db,
        paths: Paths,
        hub: UiHub,
        bridge: Bridge,
        functions: Arc<dyn FunctionHost>,
        clock: Arc<dyn Clock>,
        random: Arc<dyn Random>,
    ) -> anyhow::Result<Arc<Self>> {
        let store = ChatStore::new(db, &paths.data, clock.clone())?;
        let skills = Skills::new(paths.data.join("skills"))?;
        let providers = Providers::new();
        let live = Arc::new(Live::default());
        let ui = Ui::new(hub, store.clone(), live.clone(), providers.clone());
        let tasks = Tasks::default();
        let runner = Runner::new(Deps {
            store: store.clone(),
            extension: Arc::new(bridge.clone()) as Arc<dyn Extension>,
            ui: ui.clone(),
            live,
            functions: functions.clone(),
            providers: providers.clone(),
            clock,
            random,
            tasks: tasks.clone(),
            debug_dir: paths.data.join("debug"),
        });
        let (config_tx, _) = watch::channel(runner.config().to_json());
        tracing::info!("chat data in {}", paths.data.display());
        Ok(Arc::new(Self {
            store,
            skills,
            runner,
            ui,
            bridge,
            functions,
            paths,
            providers,
            tasks,
            config_tx,
        }))
    }

    pub fn store(&self) -> &ChatStore {
        &self.store
    }

    pub fn runner(&self) -> &Arc<Runner> {
        &self.runner
    }

    /// The runner's status, as `/ws/ui` sends it first to a tab that connects
    /// (`{"type": "status", "status": ...}`).
    pub fn status_message(&self) -> Value {
        json!({"type": "status", "status": self.runner.status()})
    }

    /// The window the chat tabs are in (Colab opens its tab there too).
    pub fn window_id(&self) -> Option<i64> {
        self.runner.window_id()
    }

    /// Where tools and other crates put files (`_ctx.attach`): the chat file store.
    pub fn files_sink(&self) -> Arc<dyn FileSink> {
        Arc::new(ChatFiles {
            store: self.store.clone(),
        })
    }

    /// The runner settings, for other crates.
    pub fn config_source(&self) -> Arc<dyn ConfigSource> {
        Arc::new(RunnerConfig {
            store: self.store.clone(),
        })
    }

    /// The runner settings as they change (Colab watches `colab_account`).
    pub fn subscribe_config(&self) -> watch::Receiver<Value> {
        self.config_tx.subscribe()
    }

    pub(crate) fn config_changed(&self, cfg: &RunnerSettings) {
        self.config_tx.send_replace(cfg.to_json());
    }

    /// The selector overrides for the extension.
    pub fn page_config(&self) -> Value {
        crate::page_config::page_config(&self.paths.data)
    }

    /// Runs the queue and follows the extension (its messages and its connection), until the
    /// future is dropped; background work started on the way stops with it.
    pub async fn run(self: Arc<Self>) {
        struct StopTasks(Tasks);
        impl Drop for StopTasks {
            fn drop(&mut self) {
                self.0.abort_all();
            }
        }
        let _stop = StopTasks(self.tasks.clone());
        let events = {
            let me = self.clone();
            async move {
                let mut rx = me.bridge.events();
                loop {
                    match rx.recv().await {
                        Ok(msg) => me.on_bridge_event(&msg),
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!(
                                "missed {n} messages from the extension; looking at the tabs again"
                            );
                            me.runner.refresh_soon();
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        };
        let connection = {
            let me = self.clone();
            async move {
                let mut rx = me.bridge.watch_connected();
                while rx.changed().await.is_ok() {
                    me.runner.refresh_soon();
                    me.runner.push_status();
                }
            }
        };
        tokio::join!(self.runner.clone().run_forever(), events, connection);
    }

    /// A message from the extension: its hello (send it the selector overrides), a tab closed,
    /// a page loaded anew.
    pub fn on_bridge_event(&self, msg: &Value) {
        let kind = msg.get("type").and_then(Value::as_str);
        if kind == Some("hello") {
            self.bridge
                .push(json!({"type": "config", "config": self.page_config()}));
        }
        if kind == Some("event") {
            let tab = msg.get("tabId").and_then(Value::as_i64);
            match (msg.get("event").and_then(Value::as_str), tab) {
                (Some("tab_closed"), Some(tab)) => self.runner.forget_tab(tab),
                (Some("page_loaded"), Some(tab)) => {
                    let page = msg
                        .get("data")
                        .and_then(|d| d.get("pageId"))
                        .and_then(Value::as_str);
                    self.runner.page_reloaded(tab, page);
                }
                _ => {}
            }
        }
        self.runner.refresh_soon();
    }

    /// What runs in the background, for `/api/debug`.
    pub(crate) fn task_list(&self) -> Vec<Value> {
        let status = self.runner.status();
        let phase = format!(
            "{}: {}",
            status.get("state").and_then(Value::as_str).unwrap_or(""),
            status.get("detail").and_then(Value::as_str).unwrap_or("")
        );
        let mut out = vec![
            json!({"name": "runner", "coro": "Runner.run_forever()", "stack": ["runner/scheduler.rs run_forever", phase]}),
            json!({"name": "bridge events", "coro": "ChatApp.run()", "stack": ["app.rs on_bridge_event"]}),
            json!({"name": "bridge connection", "coro": "ChatApp.run()", "stack": ["app.rs watch_connected"]}),
        ];
        out.extend(self.tasks.list());
        out
    }
}

impl ConfigSource for ChatApp {
    fn config(&self) -> Value {
        self.runner.config().to_json()
    }
}
