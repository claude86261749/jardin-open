//! What a toolset is: a group of functions the model can call, with settings and a status.
//!
//! The built-in toolsets (the browser and the shell sandbox) and each of the user's tool files
//! are toolsets. The registry ([`crate::Tools`]) only knows them through the [`Toolset`] trait,
//! so a new kind (an MCP server, say) is one more implementation of it.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jardin_core::files::FileSink;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// One function as the model is told about it: AI Studio's function declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionSpec {
    pub name: String,
    pub description: String,
    /// A JSON schema object: `{"type": "object", "properties": {...}, "required": [...]}`.
    pub parameters: Value,
}

impl FunctionSpec {
    /// The declaration sent to AI Studio. `parameters` is left out when there are none, as
    /// AI Studio refuses an empty object schema.
    pub fn declaration(&self) -> Value {
        let mut d = Map::new();
        d.insert("name".into(), json!(self.name));
        d.insert("description".into(), json!(self.description));
        if self.properties().is_some_and(|p| !p.is_empty()) {
            d.insert("parameters".into(), self.parameters.clone());
        }
        Value::Object(d)
    }

    pub fn properties(&self) -> Option<&Map<String, Value>> {
        self.parameters.get("properties").and_then(Value::as_object)
    }

    pub fn required(&self) -> Vec<&str> {
        self.parameters
            .get("required")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// The type a parameter is declared with (`"integer"`, `"array"`, ...).
    pub fn param_type(&self, name: &str) -> Option<&str> {
        self.properties()?.get(name)?.get("type")?.as_str()
    }
}

/// Whether a toolset can work here, and how (shown in the Tools tab).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub ok: bool,
    pub detail: String,
}

impl Status {
    pub fn ok(detail: impl Into<String>) -> Self {
        Self {
            ok: true,
            detail: detail.into(),
        }
    }
    pub fn not_ok(detail: impl Into<String>) -> Self {
        Self {
            ok: false,
            detail: detail.into(),
        }
    }
}

/// A toolset's current settings: the saved values over the defaults, as `tools.json` holds
/// them. Getters fall back to the default when a saved value has the wrong type (a hand-edited
/// file), so a toolset never runs with a setting it can't read.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    values: Map<String, Value>,
    defaults: Map<String, Value>,
}

impl Settings {
    pub fn new(values: Map<String, Value>, defaults: Map<String, Value>) -> Self {
        Self { values, defaults }
    }

    /// The values as the UI and `_ctx.settings` see them.
    pub fn values(&self) -> &Map<String, Value> {
        &self.values
    }

    fn pick(&self, key: &str, ok: impl Fn(&Value) -> bool) -> Option<&Value> {
        self.values
            .get(key)
            .filter(|v| ok(v))
            .or_else(|| self.defaults.get(key))
    }

    pub fn num(&self, key: &str) -> f64 {
        self.pick(key, |v| v.is_number())
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    }

    pub fn flag(&self, key: &str) -> bool {
        jardin_core::json::truthy(self.pick(key, |v| v.is_boolean()))
    }

    pub fn text(&self, key: &str) -> String {
        self.pick(key, |v| v.is_string())
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }
}

/// A failure inside a function, sent to the model as `{"error": "Kind: message"}`. The kinds
/// are the Python exception names the old server's messages had (`ValueError`, `RuntimeError`,
/// `TimeoutError`, ...), so the model sees the same text.
#[derive(Debug, Clone, thiserror::Error)]
pub struct ToolError {
    /// Empty for a message that is already whole (one a tool file's host formatted).
    pub kind: Cow<'static, str>,
    pub message: String,
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.kind.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.kind, self.message)
        }
    }
}

impl ToolError {
    pub fn new(kind: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
        }
    }
    /// A bad argument (`ValueError`).
    pub fn value(message: impl Into<String>) -> Self {
        Self::new("ValueError", message)
    }
    /// Something that can't be done now (`RuntimeError`).
    pub fn runtime(message: impl Into<String>) -> Self {
        Self::new("RuntimeError", message)
    }
    /// A browser failure (`Error`, as Playwright named its errors).
    pub fn error(message: impl Into<String>) -> Self {
        Self::new("Error", message)
    }
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new("TimeoutError", message)
    }
    /// A message that is already whole (`"TypeError: ..."`), sent as it is.
    pub fn whole(message: impl Into<String>) -> Self {
        Self::new("", message)
    }
    /// An operating-system error about a path, as Python words it:
    /// `FileNotFoundError: [Errno 2] No such file or directory: '/work/x'`.
    pub fn os(e: &std::io::Error, path: &str) -> Self {
        use std::io::ErrorKind as K;
        let kind = match e.kind() {
            K::NotFound => "FileNotFoundError",
            K::PermissionDenied => "PermissionError",
            K::AlreadyExists => "FileExistsError",
            K::IsADirectory => "IsADirectoryError",
            K::NotADirectory => "NotADirectoryError",
            _ => "OSError",
        };
        let text = e.to_string();
        // io::Error prints "No such file or directory (os error 2)"; Python prints "[Errno 2] ...".
        let message = match (e.raw_os_error(), text.rsplit_once(" (os error")) {
            (Some(n), Some((what, _))) => {
                format!("[Errno {n}] {what}: {}", crate::pyfmt::repr_str(path))
            }
            _ => format!("{text}: {}", crate::pyfmt::repr_str(path)),
        };
        Self::new(kind, message)
    }
}

/// What a function gets besides its arguments (the old `_ctx`): the chat it runs for, its
/// toolset's settings, and a way to show the user a file next to the call.
pub struct ToolCtx {
    pub chat_id: String,
    pub settings: Settings,
    files: Arc<dyn FileSink>,
    attached: Mutex<Vec<Value>>,
}

impl ToolCtx {
    pub fn new(chat_id: &str, settings: Settings, files: Arc<dyn FileSink>) -> Self {
        let chat_id = if chat_id.is_empty() {
            "default"
        } else {
            chat_id
        };
        Self {
            chat_id: chat_id.to_string(),
            settings,
            files,
            attached: Mutex::new(Vec::new()),
        }
    }

    /// Stores a file and shows it to the user with this call (images are displayed). Returns
    /// the stored file's record.
    pub fn attach(&self, name: &str, mime: &str, data: &[u8]) -> Result<Value, ToolError> {
        let rec = self
            .files
            .add(name, mime, data, "tool")
            .map_err(|e| ToolError::runtime(format!("{e:#}")))?;
        let id = rec
            .get("id")
            .cloned()
            .unwrap_or(Value::String(String::new()));
        self.attached
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(json!({"id": id, "name": name, "type": mime}));
        Ok(rec)
    }

    /// The files attached so far, as the call's record lists them.
    pub fn attached(&self) -> Vec<Value> {
        self.attached
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

/// A group of functions: built in (the browser, the shell sandbox) or from outside (a user's
/// tool file). Calls get whole numbers given to integer parameters; a built-in toolset's
/// arguments are also checked against its declaration first (every required one there, none
/// unknown), while an outside toolset checks its own (a tool file's host binds them to the
/// Python signature).
#[async_trait::async_trait]
pub trait Toolset: Send + Sync + 'static {
    /// `"browser"`, `"shell"`, or `"file:<name>.py"`.
    fn id(&self) -> &str;
    fn title(&self) -> &str;
    fn description(&self) -> &str;
    /// Built-in toolsets have settings and a status; tool files have neither.
    fn builtin(&self) -> bool;
    /// Why the toolset couldn't be loaded (a tool file with a syntax error, say).
    fn error(&self) -> Option<&str> {
        None
    }
    /// The settings as the UI draws them (`{"key", "label", "type", "default", ...}`).
    fn settings_spec(&self) -> &[Value] {
        &[]
    }
    fn functions(&self) -> &[FunctionSpec];
    /// Whether it can run here, for the Tools tab. `None`: nothing to say.
    fn status(&self, _settings: &Settings) -> Option<Status> {
        None
    }
    /// A function's own time limit, when it has one (otherwise the runner's applies).
    fn timeout(&self, _name: &str, _settings: &Settings) -> Option<Duration> {
        None
    }
    /// Runs one function. `Ok(value)`: a JSON object is the response as it is, anything else
    /// becomes `{"result": value}`.
    async fn call(
        &self,
        name: &str,
        args: Map<String, Value>,
        ctx: &ToolCtx,
    ) -> Result<Value, ToolError>;
    /// A chat was deleted: drop what is kept for it.
    async fn forget(&self, _chat_id: &str) {}
    /// The server is stopping.
    async fn shutdown(&self) {}
}

/// A built-in toolset's fixed description, read from its `toolset.json` (the declarations
/// are data: they are exactly what the model is told, kept apart from the code).
#[derive(Debug, Clone, Deserialize)]
pub struct BuiltinSpec {
    pub title: String,
    pub description: String,
    pub settings: Vec<Value>,
    pub functions: Vec<FunctionSpec>,
}

impl BuiltinSpec {
    pub fn parse(json: &str) -> Self {
        serde_json::from_str(json).expect("a built-in toolset.json is valid (checked by the tests)")
    }

    /// The defaults of every setting, by key.
    pub fn defaults(&self) -> Map<String, Value> {
        self.settings
            .iter()
            .filter_map(|s| {
                Some((
                    s.get("key")?.as_str()?.to_string(),
                    s.get("default").cloned().unwrap_or(Value::Null),
                ))
            })
            .collect()
    }
}

/// Typed arguments from the JSON the model sent, with Python's tolerance for `null` meaning
/// "not given" (the default applies).
pub fn parse_args<T: serde::de::DeserializeOwned>(
    name: &str,
    args: Map<String, Value>,
) -> Result<T, ToolError> {
    let args: Map<String, Value> = args.into_iter().filter(|(_, v)| !v.is_null()).collect();
    serde_json::from_value(Value::Object(args))
        .map_err(|e| ToolError::new("TypeError", format!("Wrong arguments for {name}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_errors_read_like_python() {
        let e = std::io::Error::from_raw_os_error(2);
        let t = ToolError::os(&e, "/work/x.txt").to_string();
        assert_eq!(
            t,
            "FileNotFoundError: [Errno 2] No such file or directory: '/work/x.txt'"
        );
    }

    #[test]
    fn settings_fall_back_to_defaults() {
        let s = Settings::new(
            json!({"a": "lots", "b": 3}).as_object().unwrap().clone(),
            json!({"a": 8192, "b": 1, "c": true})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(s.num("a"), 8192.0);
        assert_eq!(s.num("b"), 3.0);
        assert!(s.flag("c"));
    }
}
