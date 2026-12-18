//! Settings › Runner, and the run settings of a chat.
//!
//! **Runner settings** ([`RunnerSettings`]) are one JSON object in the kv table (`runner`),
//! laid over [`RunnerSettings::default`]. They are typed here, so the runner never meets a
//! string where it wants a number; a stored value of the wrong type falls back to its default
//! rather than failing every run. [`RunnerSettings::update`] is `PUT /api/runner-settings`: the
//! same coercions and the same error texts as before. Other crates read the settings as JSON
//! through `jardin_core::config::ConfigSource` (code sessions: `code_max_running`, ...; Colab:
//! `colab_account`, `colab_poll_min`, `code_colab_credentials`).
//!
//! **A chat's settings** are an open JSON object the UI owns (`provider`, `model`, `system`,
//! `controls`, `texts`, `functions`, `skills`, ...): kept as JSON, with [`merge_settings`] the
//! one rule for laying settings over others.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::accounts;
use crate::util::py;

/// Settings › Runner (and Settings › Code's runner part). Field order is the order the UI lists
/// them in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunnerSettings {
    pub aistudio_url: String,
    pub gemini_url: String,
    /// Your Google accounts signed in to Firefox, for chats (Settings › Accounts):
    /// `[{"n": 1, "label": "Work"}]`, `n` being the account's number in Google's addresses (`/u/1/`).
    pub chat_accounts: Vec<Value>,
    /// The account chats run on now; -1 for none (the addresses above decide).
    pub chat_account: i64,
    /// `require` | `trust`.
    pub temporary: String,
    /// Hot chats kept open, one AI Studio tab each.
    pub max_tabs: i64,
    /// The same for the Gemini app.
    pub gemini_max_tabs: i64,
    pub max_tries: i64,
    /// Seconds; doubles each failed try.
    pub backoff_base: i64,
    pub backoff_max: i64,
    /// The first wait after a rate-limit or quota error.
    pub rate_limit_base: i64,
    /// The whole run, in seconds, not counting time in AI Studio's queue.
    pub run_timeout: i64,
    /// How long AI Studio may keep a request queued ("Thinking", nothing yet).
    pub queue_timeout: i64,
    /// The answer must stop changing this long.
    pub stable_ms: i64,
    /// Reload the tab after this many failures in a row (of its site).
    pub reload_after_failures: i64,
    /// Send earlier files again when a chat is replayed.
    pub reattach_files: bool,
    /// Ask the Gemini app for text, not its widgets (house.rs).
    pub plain_answers: bool,
    /// Ask for files as "File: name" + a block, and save them.
    pub output_files: bool,
    /// Function call rounds in one answer before giving up.
    pub max_function_rounds: i64,
    /// Seconds one server function may run.
    pub function_timeout: i64,
    /// Code sessions running at once.
    pub code_max_running: i64,
    /// Whether a code session's sandbox may use this computer's nix-daemon (which downloads
    /// outside agy's guard; declared on each session).
    pub code_nix_daemon: bool,
    pub code_colab_credentials: String,
    /// The Google account (email) whose Colab compute units are read, through Firefox.
    pub colab_account: String,
    /// How often Colab's compute units and runtimes are read, in minutes.
    pub colab_poll_min: f64,
    pub paused: bool,
}

impl Default for RunnerSettings {
    fn default() -> Self {
        Self {
            aistudio_url: "https://aistudio.google.com/prompts/new_chat".into(),
            gemini_url: "https://gemini.google.com/app".into(),
            chat_accounts: vec![],
            chat_account: -1,
            temporary: "require".into(),
            max_tabs: 4,
            gemini_max_tabs: 2,
            max_tries: 8,
            backoff_base: 5,
            backoff_max: 300,
            rate_limit_base: 60,
            run_timeout: 900,
            queue_timeout: 1800,
            stable_ms: 1500,
            reload_after_failures: 2,
            reattach_files: true,
            plain_answers: true,
            output_files: true,
            max_function_rounds: 10,
            function_timeout: 60,
            code_max_running: 2,
            code_nix_daemon: true,
            code_colab_credentials: "~/.config/agy-sandboxed/colab-credentials.json".into(),
            colab_account: String::new(),
            colab_poll_min: 10.0,
            paused: false,
        }
    }
}

/// How one setting's value is read from JSON, after its default's type (as the Python server's
/// `type(default)(value)`).
enum Shape {
    Bool,
    Int,
    Float,
    Text,
    List,
}

fn shape(default: &Value) -> Shape {
    match default {
        Value::Bool(_) => Shape::Bool,
        Value::Number(n) if n.is_f64() => Shape::Float,
        Value::Number(_) => Shape::Int,
        Value::Array(_) => Shape::List,
        _ => Shape::Text,
    }
}

fn coerce(default: &Value, v: &Value) -> Option<Value> {
    Some(match shape(default) {
        Shape::Bool => Value::Bool(jardin_core::json::truthy(Some(v))),
        Shape::Int => Value::from(py::py_int(v)?),
        Shape::Float => serde_json::Number::from_f64(py::py_float(v)?).map(Value::Number)?,
        Shape::Text => match v {
            Value::String(_) => v.clone(),
            Value::Number(_) | Value::Bool(_) => Value::String(py::py_str(v)),
            _ => return None,
        },
        Shape::List => match v {
            Value::Array(_) => v.clone(),
            _ => return None,
        },
    })
}

impl RunnerSettings {
    /// The defaults as JSON (`runnerDefaults` in `/api/bootstrap`).
    pub fn defaults_json() -> Value {
        serde_json::to_value(Self::default()).unwrap_or(Value::Null)
    }

    /// The settings from what is stored: each value of the right type, else its default.
    pub fn from_stored(stored: Option<&Value>) -> Self {
        let defaults = Self::defaults_json();
        let mut out = defaults.as_object().cloned().unwrap_or_default();
        if let Some(Value::Object(s)) = stored {
            for (k, d) in defaults.as_object().into_iter().flatten() {
                if let Some(v) = s.get(k).and_then(|v| coerce(d, v)) {
                    out.insert(k.clone(), v);
                }
            }
        }
        serde_json::from_value(Value::Object(out)).unwrap_or_default()
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// `PUT /api/runner-settings`: `body` laid over these settings, checked. The error is the
    /// text the UI shows.
    pub fn update(&self, body: &Map<String, Value>) -> Result<Self, String> {
        let defaults = Self::defaults_json();
        let mut cfg = self.to_json().as_object().cloned().unwrap_or_default();
        for (k, d) in defaults.as_object().into_iter().flatten() {
            let Some(v) = body.get(k) else { continue };
            let v = match shape(d) {
                Shape::Int | Shape::Float => {
                    coerce(d, v).ok_or_else(|| format!("{k} must be a number"))?
                }
                Shape::List => v.clone(),
                Shape::Text => coerce(d, v).ok_or_else(|| format!("{k} must be text"))?,
                Shape::Bool => coerce(d, v).unwrap_or(Value::Bool(false)),
            };
            cfg.insert(k.clone(), v);
        }
        let temporary = cfg.get("temporary").and_then(Value::as_str).unwrap_or("");
        if temporary != "require" && temporary != "trust" {
            return Err("temporary must be 'require' or 'trust'".into());
        }
        let Some(list) = cfg.get("chat_accounts").and_then(Value::as_array).cloned() else {
            return Err("chat_accounts must be a list of {n, label}".into());
        };
        let mut numbers = Vec::new();
        for a in &list {
            let n = a.as_object().and_then(|o| o.get("n")).and_then(py::py_int).ok_or_else(|| {
                "Each Google account needs its number (n): 0 for the first in Firefox, 1, 2, ...".to_string()
            })?;
            if !(0..100).contains(&n) {
                return Err(format!("A Google account's number is 0 to 99, not {n}"));
            }
            numbers.push(n);
        }
        let mut unique = numbers.clone();
        unique.sort_unstable();
        unique.dedup();
        if unique.len() != numbers.len() {
            return Err("Two Google accounts have the same number".into());
        }
        let mut out: Self =
            serde_json::from_value(Value::Object(cfg)).map_err(|e| e.to_string())?;
        out.chat_accounts = accounts::chat_accounts(&out)
            .into_iter()
            .map(|a| json!({"n": a.n, "label": a.label}))
            .collect();
        if out.chat_account >= 0 && !numbers.contains(&out.chat_account) {
            return Err(format!(
                "No Google account {} in the list",
                out.chat_account
            ));
        }
        Ok(out)
    }
}

/// Lays `overlay` over `base`: `controls` and `texts` are merged key by key, everything else is
/// replaced; both always exist afterwards.
pub fn merge_settings(base: &Value, overlay: &Value) -> Map<String, Value> {
    let mut out = base.as_object().cloned().unwrap_or_default();
    if let Some(o) = overlay.as_object() {
        for (k, v) in o {
            if k == "controls" || k == "texts" {
                let mut merged = out
                    .get(k)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let Some(v) = v.as_object() {
                    for (kk, vv) in v {
                        merged.insert(kk.clone(), vv.clone());
                    }
                }
                out.insert(k.clone(), Value::Object(merged));
            } else {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    for k in ["controls", "texts"] {
        if !out.contains_key(k) {
            out.insert(k.into(), json!({}));
        }
    }
    out
}

/// A chat setting's controls (`{"switch:Function calling": true, ...}`).
pub fn controls(settings: &Map<String, Value>) -> Map<String, Value> {
    settings
        .get("controls")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_of_the_wrong_type_fall_back() {
        let s = RunnerSettings::from_stored(Some(
            &json!({"max_tabs": "3", "paused": 1, "aistudio_url": null, "x": 1}),
        ));
        assert_eq!(s.max_tabs, 3);
        assert!(s.paused);
        assert_eq!(s.aistudio_url, RunnerSettings::default().aistudio_url);
        assert_eq!(
            RunnerSettings::defaults_json()["colab_poll_min"],
            json!(10.0)
        );
        assert_eq!(
            RunnerSettings::defaults_json()["code_nix_daemon"],
            json!(true)
        );
        let off = RunnerSettings::from_stored(Some(&json!({"code_nix_daemon": false})));
        assert!(!off.code_nix_daemon);
    }

    #[test]
    fn updates_are_checked_as_before() {
        let s = RunnerSettings::default();
        let put = |v: Value| s.update(v.as_object().unwrap());
        assert_eq!(
            put(json!({"max_tabs": "x"})).unwrap_err(),
            "max_tabs must be a number"
        );
        assert_eq!(
            put(json!({"temporary": "maybe"})).unwrap_err(),
            "temporary must be 'require' or 'trust'"
        );
        assert_eq!(
            put(json!({"chat_accounts": [{"n": 1}, {"n": 1}]})).unwrap_err(),
            "Two Google accounts have the same number"
        );
        assert_eq!(
            put(json!({"chat_accounts": [{"n": 100}]})).unwrap_err(),
            "A Google account's number is 0 to 99, not 100"
        );
        assert_eq!(
            put(json!({"chat_account": 7})).unwrap_err(),
            "No Google account 7 in the list"
        );
        let ok = put(json!({"chat_accounts": [{"n": 3, "label": " Work "}, {"n": "0"}], "chat_account": 3, "max_tabs": 2.7})).unwrap();
        assert_eq!(
            ok.chat_accounts,
            vec![
                json!({"n": 3, "label": "Work"}),
                json!({"n": 0, "label": "Account 0"})
            ]
        );
        assert_eq!(ok.max_tabs, 2);
    }

    #[test]
    fn merging_settings() {
        let base = json!({"model": "a", "controls": {"x": 1, "y": 2}, "system": "s"});
        let m = merge_settings(&base, &json!({"model": "b", "controls": {"y": 3}}));
        assert_eq!(
            Value::Object(m),
            json!({"model": "b", "controls": {"x": 1, "y": 3}, "system": "s", "texts": {}})
        );
    }
}
