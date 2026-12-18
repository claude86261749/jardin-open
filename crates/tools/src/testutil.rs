//! Helpers for the tests: a file store in memory and contexts to call functions with.

use std::sync::{Arc, Mutex};

use jardin_core::files::FileSink;
use serde_json::{Map, Value, json};

use crate::toolset::{BuiltinSpec, Settings, ToolCtx};

/// Keeps what functions attach, in memory.
#[derive(Default)]
pub struct MemFiles {
    pub files: Mutex<Vec<(String, String, Vec<u8>)>>,
}

impl FileSink for MemFiles {
    fn add(&self, name: &str, mime: &str, data: &[u8], origin: &str) -> anyhow::Result<Value> {
        let mut files = self.files.lock().unwrap();
        files.push((name.to_string(), mime.to_string(), data.to_vec()));
        Ok(
            json!({"id": format!("f{}", files.len()), "name": name, "type": mime, "size": data.len(), "origin": origin}),
        )
    }
}

/// A built-in toolset's default settings, with some changed.
pub fn settings(spec_json: &str, changes: Value) -> Settings {
    let spec = BuiltinSpec::parse(spec_json);
    let defaults = spec.defaults();
    let mut values = defaults.clone();
    if let Value::Object(m) = changes {
        values.extend(m);
    }
    Settings::new(values, defaults)
}

pub fn ctx(chat: &str, settings: Settings) -> (ToolCtx, Arc<MemFiles>) {
    let files = Arc::new(MemFiles::default());
    (ToolCtx::new(chat, settings, files.clone()), files)
}

pub fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// Whether a program is on PATH; tests that need it say so and stop when it isn't.
pub fn have(program: &str) -> bool {
    let found = which::which(program).is_ok();
    if !found {
        eprintln!(
            "SKIPPED: {program} isn't on PATH (run the tests in `nix develop` of the old server's flake)"
        );
    }
    found
}
