//! The registry: every toolset, which functions are on, their settings, and running a call.
//!
//! This is what the chat runner talks to (through [`FunctionHost`]) and what the Tools tab's
//! routes read and change. Everything is read from disk when used (`tools.json`, the tools
//! folder), so a change made in an editor applies at once, as with the Python server.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use jardin_core::config::ConfigSource;
use jardin_core::events::UiHub;
use jardin_core::files::FileSink;
use jardin_core::functions::FunctionHost;
use jardin_core::paths::Paths;
use jardin_core::{ApiError, ApiResult};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::config::{ToolsConfig, coerce_setting};
use crate::declarations::{check_bind, coerce};
use crate::toolset::{FunctionSpec, Settings, ToolCtx, Toolset};
use crate::userfiles::UserFiles;
use crate::userfiles::host::HostProgram;
use crate::{browser, pyfmt, shell};

/// The source of a new tool file made with "New file" in the Tools tab.
pub const NEW_FILE: &str = r#""""My tools. Every top-level function here can be called by the model."""


def word_count(text: str) -> dict:
    """Counts the words and characters in a text.

    Args:
        text: The text to count.
    """
    return {"words": len(text.split()), "characters": len(text)}
"#;

/// The runner's limit per call when it has none of its own, and the Tools tab's test runs'.
const DEFAULT_FUNCTION_TIMEOUT: f64 = 60.0;

fn file_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_-]{0,63}\.py$").expect("valid regex"))
}

/// Every function the model can call on this computer. Made once at start-up; see
/// [`Tools::new`].
pub struct Tools {
    folder: PathBuf,
    config_path: PathBuf,
    builtins: Vec<Arc<dyn Toolset>>,
    user: UserFiles,
    files: Arc<dyn FileSink>,
    /// Read-modify-write of `tools.json` one at a time.
    config_lock: Mutex<()>,
    ui: OnceLock<UiHub>,
    runner: OnceLock<Arc<dyn ConfigSource>>,
    /// Itself, for work handed to blocking threads.
    me: Weak<Tools>,
}

/// What saving a tool file gave: its import error, if any, and its functions.
#[derive(Debug, Clone)]
pub struct Saved {
    pub error: Option<String>,
    pub functions: Vec<String>,
}

impl Tools {
    /// The registry with the built-in toolsets and the user's tool files (`paths.tools`, made
    /// if missing). `tools.json` and the sandbox's workspaces live in `paths.data`; `files`
    /// stores what functions show the user (screenshots, `_ctx.attach`).
    pub fn new(paths: &Paths, files: Arc<dyn FileSink>) -> anyhow::Result<Arc<Self>> {
        std::fs::create_dir_all(&paths.tools)?;
        std::fs::create_dir_all(&paths.data)?;
        let builtins: Vec<Arc<dyn Toolset>> = vec![
            Arc::new(browser::Browser::new(&paths.data)),
            Arc::new(shell::Shell::new(&paths.data)),
        ];
        let user = UserFiles::new(HostProgram::install(&paths.data, &paths.tools)?);
        Ok(Arc::new_cyclic(|me| Self {
            folder: paths.tools.clone(),
            config_path: paths.data.join("tools.json"),
            builtins,
            user,
            files,
            config_lock: Mutex::new(()),
            ui: OnceLock::new(),
            runner: OnceLock::new(),
            me: me.clone(),
        }))
    }

    /// Connects the registry to the UI (told when functions change) and to the runner's
    /// settings (`function_timeout`, used by test runs). Call once at start-up; without it
    /// nothing is pushed to the UI and tests get 60 s.
    pub fn connect(&self, ui: UiHub, runner: Arc<dyn ConfigSource>) {
        let _ = self.ui.set(ui);
        let _ = self.runner.set(runner);
    }

    /// The runner's time limit per function (Settings › Runner).
    pub fn function_timeout(&self) -> Duration {
        let secs = self
            .runner
            .get()
            .and_then(|r| r.config().get("function_timeout").and_then(Value::as_f64))
            .filter(|s| *s > 0.0)
            .unwrap_or(DEFAULT_FUNCTION_TIMEOUT);
        Duration::try_from_secs_f64(secs).unwrap_or(Duration::from_secs(60))
    }

    /// The built-ins, then the tool files in name order (blocking: changed files are imported).
    pub fn toolsets(&self) -> Vec<Arc<dyn Toolset>> {
        let mut out = self.builtins.clone();
        out.extend(
            self.user
                .refresh()
                .into_iter()
                .map(|t| t as Arc<dyn Toolset>),
        );
        out
    }

    /// Every function by name, on or off. A file's function replaces a built-in (or an
    /// earlier file's) of the same name.
    fn all(&self) -> HashMap<String, (Arc<dyn Toolset>, FunctionSpec)> {
        let mut out = HashMap::new();
        for ts in self.toolsets() {
            for f in ts.functions() {
                out.insert(f.name.clone(), (ts.clone(), f.clone()));
            }
        }
        out
    }

    // ---------------------------------------------------------------- tools.json

    pub fn config(&self) -> ToolsConfig {
        ToolsConfig::load(&self.config_path)
    }

    fn builtin(&self, id: &str) -> Option<&Arc<dyn Toolset>> {
        self.builtins.iter().find(|t| t.id() == id)
    }

    /// A toolset's settings: the saved values over the defaults.
    pub fn settings_for(&self, toolset: &str, cfg: &ToolsConfig) -> Settings {
        let defaults: Map<String, Value> = self
            .builtin(toolset)
            .map(|t| {
                t.settings_spec()
                    .iter()
                    .filter_map(|s| {
                        Some((
                            s.get("key")?.as_str()?.to_string(),
                            s.get("default").cloned()?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut values = defaults.clone();
        values.extend(cfg.saved(toolset));
        Settings::new(values, defaults)
    }

    /// Turns functions off (`disabled` replaces the list) and changes built-in settings
    /// (`{"shell": {"memory_mb": 4096}}`). An error says what was wrong; nothing is saved then.
    pub fn update_config(
        &self,
        disabled: Option<Vec<String>>,
        settings: Option<Map<String, Value>>,
    ) -> Result<(), String> {
        let _guard = self.config_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut cfg = self.config();
        if let Some(d) = disabled {
            cfg.set_disabled(&d);
        }
        for (tid, values) in settings.unwrap_or_default() {
            let ts = self
                .builtin(&tid)
                .ok_or_else(|| format!("There is no toolset {tid}"))?;
            let spec: HashMap<&str, &Value> = ts
                .settings_spec()
                .iter()
                .filter_map(|s| Some((s.get("key")?.as_str()?, s)))
                .collect();
            let mut clean = cfg.saved(&tid);
            let values = match values {
                Value::Object(m) => m,
                Value::Null => Map::new(),
                _ => return Err(format!("The settings of {tid} must be an object")),
            };
            for (k, v) in values {
                let s = spec
                    .get(k.as_str())
                    .ok_or_else(|| format!("{} has no setting {k}", ts.title()))?;
                clean.insert(k, coerce_setting(s, &v)?);
            }
            cfg.set_saved(&tid, clean);
        }
        cfg.save(&self.config_path)
            .map_err(|e| format!("couldn't save {}: {e}", self.config_path.display()))
    }

    // ---------------------------------------------------------------- tool files

    /// The path of a tool file, or why the name isn't one.
    pub fn file_path(&self, name: &str) -> ApiResult<PathBuf> {
        if !file_re().is_match(name) {
            return Err(ApiError::bad_request(
                "A tool file name is letters, digits, _ and -, ending in .py",
            ));
        }
        Ok(self.folder.join(name))
    }

    pub fn read_file(&self, name: &str) -> ApiResult<String> {
        let path = self.file_path(name)?;
        match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8(bytes)
                .map_err(|e| ApiError::bad_request(format!("{name} isn't UTF-8 text: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(ApiError::not_found("No such tool file"))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Creates or replaces a tool file and imports it at once.
    pub fn write_file(&self, name: &str, source: &str) -> ApiResult<Saved> {
        let path = self.file_path(name)?;
        let tmp = self.folder.join(format!("{name}.tmp"));
        std::fs::write(&tmp, source)?;
        std::fs::rename(&tmp, &path)?;
        self.user.invalidate(name);
        let ts = self.user.refresh().into_iter().find(|t| t.title() == name);
        let ts = ts.ok_or_else(|| {
            ApiError::internal(format!("{name} was written but isn't in the tools folder"))
        })?;
        Ok(Saved {
            error: ts.error().map(str::to_string),
            functions: ts.functions().iter().map(|f| f.name.clone()).collect(),
        })
    }

    pub fn delete_file(&self, name: &str) -> ApiResult<()> {
        let path = self.file_path(name)?;
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        self.user.refresh();
        Ok(())
    }

    // ---------------------------------------------------------------- what the UI and runner see

    /// Every toolset with its functions, settings and status (`GET /api/tools`).
    pub fn public(&self) -> Value {
        let cfg = self.config();
        let mut sets = Vec::new();
        let mut names: HashMap<String, String> = HashMap::new();
        let mut errors = Vec::new();
        let mut enabled = Vec::new();
        for ts in self.toolsets() {
            let builtin = ts.builtin();
            let settings = self.settings_for(ts.id(), &cfg);
            let status = if builtin { ts.status(&settings) } else { None };
            if let (Some(e), false) = (ts.error(), builtin) {
                errors.push(json!({"file": ts.title(), "error": e}));
            }
            let mut fns = Vec::new();
            for f in ts.functions() {
                if let (Some(other), false) = (names.get(&f.name), builtin) {
                    errors.push(json!({"file": ts.title(),
                        "error": format!("{} is also defined in {other}; this one is used", f.name)}));
                }
                names.insert(f.name.clone(), ts.title().to_string());
                let on = cfg.enabled(&f.name);
                let public = json!({"name": f.name, "description": f.description, "parameters": f.parameters,
                                    "source": ts.title(), "toolset": ts.id(), "enabled": on});
                if on {
                    enabled.push(public.clone());
                }
                fns.push(public);
            }
            sets.push(json!({
                "id": ts.id(), "title": ts.title(), "description": ts.description(), "builtin": builtin,
                "error": ts.error(), "status": status, "settings_spec": ts.settings_spec(),
                "settings": if builtin { Value::Object(settings.values().clone()) } else { json!({}) },
                "functions": fns,
            }));
        }
        json!({"folder": self.folder.display().to_string(), "config": self.config_path.display().to_string(),
               "toolsets": sets, "functions": enabled, "errors": errors})
    }

    /// Tells every open tab that functions changed, and returns what they now are.
    pub fn changed(&self) -> Value {
        let public = self.public();
        if let Some(ui) = self.ui.get() {
            ui.send(json!({"type": "functions", "functions": public}));
        }
        public
    }

    /// Declarations for the named functions that exist and are on, and the names left out.
    pub fn declarations(&self, names: &[String]) -> (Vec<Value>, Vec<String>) {
        let fns = self.all();
        let cfg = self.config();
        let ok = |n: &String| fns.contains_key(n) && cfg.enabled(n);
        let decls = names
            .iter()
            .filter(|n| ok(n))
            .map(|n| fns[n].1.declaration())
            .collect();
        (decls, names.iter().filter(|n| !ok(n)).cloned().collect())
    }

    /// Runs one function call. Never fails: a failure is `{"error": ...}` for the model.
    /// The record is `{"name", "args", "response", "error", "ms", "files"}`.
    pub async fn call(&self, name: &str, args: Value, timeout: Duration, chat_id: &str) -> Value {
        let t0 = Instant::now();
        let args = if args.is_null() { json!({}) } else { args };
        let record = |response: Value, error: Option<String>, files: Vec<Value>| {
            json!({"name": name, "args": args, "response": response, "error": error,
                   "ms": t0.elapsed().as_millis() as u64, "files": files})
        };
        let failed = |msg: String| record(json!({"error": msg}), Some(msg.clone()), vec![]);

        // Reading the folder may import changed tool files: off the async threads.
        let found = match self.me.upgrade() {
            Some(me) => {
                let n = name.to_string();
                tokio::task::spawn_blocking(move || me.all().remove(&n).map(|f| (f, me.config())))
                    .await
                    .ok()
                    .flatten()
            }
            None => self.all().remove(name).map(|f| (f, self.config())),
        };
        let Some(((toolset, spec), cfg)) = found else {
            return failed(format!(
                "There is no function named {} on this computer.",
                pyfmt::repr_str(name)
            ));
        };
        if !cfg.enabled(name) {
            return failed(format!(
                "The function {name} is turned off on this computer."
            ));
        }
        let Some(obj) = args.as_object() else {
            return failed("The arguments must be a JSON object.".into());
        };
        let settings = self.settings_for(toolset.id(), &cfg);
        let kwargs = coerce(&spec, obj.clone());
        if toolset.builtin() {
            if let Err(e) = check_bind(&spec, &kwargs) {
                return failed(format!("Wrong arguments for {name}: {e}"));
            }
        }
        let limit = toolset.timeout(name, &settings).unwrap_or(timeout);
        let ctx = ToolCtx::new(chat_id, settings, self.files.clone());
        let outcome = tokio::time::timeout(limit, toolset.call(name, kwargs, &ctx)).await;
        let (response, error) = match outcome {
            Err(_) => {
                let msg = format!(
                    "{name} didn't finish within {} seconds.",
                    pyfmt::g(limit.as_secs_f64())
                );
                (json!({"error": msg}), Some(msg))
            }
            Ok(Err(e)) => {
                let msg = e.to_string();
                (json!({"error": msg}), Some(msg))
            }
            Ok(Ok(v @ Value::Object(_))) => (v, None),
            Ok(Ok(v)) => (json!({"result": v}), None),
        };
        record(response, error, ctx.attached())
    }

    /// A chat was deleted: its browser session and sandbox workspace go.
    pub async fn forget_chat(&self, chat_id: &str) {
        for ts in &self.builtins {
            ts.forget(chat_id).await;
        }
    }

    /// The server is stopping: browsers close, tool hosts stop.
    pub async fn shutdown(&self) {
        for ts in &self.builtins {
            ts.shutdown().await;
        }
        self.user.shutdown();
    }

    /// Runs blocking registry work (reading the tools folder may import files) off the
    /// async threads.
    pub async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Tools) -> T + Send + 'static,
    ) -> T {
        match self.me.upgrade() {
            Some(me) => match tokio::task::spawn_blocking(move || f(&me)).await {
                Ok(v) => v,
                Err(e) => std::panic::resume_unwind(e.into_panic()),
            },
            None => f(self),
        }
    }
}

#[async_trait::async_trait]
impl FunctionHost for Tools {
    fn declarations(&self, names: &[String]) -> (Vec<Value>, Vec<String>) {
        Tools::declarations(self, names)
    }

    async fn call(&self, name: &str, args: Value, timeout: Duration, chat_id: &str) -> Value {
        Tools::call(self, name, args, timeout, chat_id).await
    }

    fn public(&self) -> Value {
        Tools::public(self)
    }

    async fn forget_chat(&self, chat_id: &str) {
        Tools::forget_chat(self, chat_id).await
    }
}
