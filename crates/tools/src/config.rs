//! `tools.json`: which functions are turned off, and the built-in toolsets' settings.
//!
//! ```json
//! {"disabled": ["shell_reset"], "settings": {"shell": {"memory_mb": 4096}}}
//! ```
//!
//! The file is the one the Python server wrote, read and written the same way: unknown keys
//! are kept, a missing or broken file counts as empty, and it is replaced atomically.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::pyfmt;

/// The contents of `tools.json`, with `disabled` and `settings` always present.
#[derive(Debug, Clone)]
pub struct ToolsConfig(Map<String, Value>);

impl ToolsConfig {
    pub fn load(path: &Path) -> Self {
        let mut cfg = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        cfg.entry("disabled").or_insert_with(|| json!([]));
        cfg.entry("settings").or_insert_with(|| json!({}));
        Self(cfg)
    }

    /// Writes the file whole (a temporary file renamed over it), as `json.dumps(indent=2)` did.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let tmp: PathBuf = path.with_extension("tmp");
        let text = serde_json::to_string_pretty(&Value::Object(self.0.clone()))
            .map_err(std::io::Error::other)?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    pub fn enabled(&self, name: &str) -> bool {
        match self.0.get("disabled") {
            Some(Value::Array(a)) => !a.iter().any(|v| v.as_str() == Some(name)),
            _ => true,
        }
    }

    /// The saved values of a toolset (not merged with its defaults).
    pub fn saved(&self, toolset: &str) -> Map<String, Value> {
        match self.0.get("settings").and_then(|s| s.get(toolset)) {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        }
    }

    pub fn set_disabled(&mut self, names: &[String]) {
        let mut names: Vec<String> = names.to_vec();
        names.sort();
        names.dedup();
        self.0.insert("disabled".into(), json!(names));
    }

    pub fn set_saved(&mut self, toolset: &str, values: Map<String, Value>) {
        let settings = self.0.entry("settings").or_insert_with(|| json!({}));
        if !settings.is_object() {
            *settings = json!({});
        }
        if let Some(m) = settings.as_object_mut() {
            m.insert(toolset.to_string(), Value::Object(values));
        }
    }
}

/// A setting's value as the spec wants it, or why not (the Python server's `_setting_value`):
/// booleans by truthiness, numbers parsed and kept within `min`..`max` (whole numbers stored
/// as integers), a select's value one of its options, text as text.
pub fn coerce_setting(spec: &Value, v: &Value) -> Result<Value, String> {
    let label = spec.get("label").and_then(Value::as_str).unwrap_or("");
    match spec.get("type").and_then(Value::as_str).unwrap_or("text") {
        "bool" => Ok(Value::Bool(jardin_core::json::truthy(Some(v)))),
        "number" => {
            let n = match v {
                Value::Number(n) => n.as_f64(),
                Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }
            // NaN passed Python's range check and then broke the file; it is refused here.
            .filter(|n| !n.is_nan())
            .ok_or_else(|| format!("{label} must be a number"))?;
            let min = spec.get("min").and_then(Value::as_f64);
            let max = spec.get("max").and_then(Value::as_f64);
            if min.is_some_and(|m| n < m) || max.is_some_and(|m| n > m) {
                let shown = |k: &str| {
                    spec.get(k)
                        .map(pyfmt::str_of)
                        .unwrap_or_else(|| "None".into())
                };
                return Err(format!(
                    "{label} must be between {} and {}",
                    shown("min"),
                    shown("max")
                ));
            }
            if n.fract() == 0.0 && n.abs() < 9.0e15 {
                Ok(json!(n as i64))
            } else {
                Ok(json!(n))
            }
        }
        "select" => {
            let options = spec
                .get("options")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let ok = options.iter().any(|o| match o {
                Value::Array(pair) => pair.first() == Some(v),
                other => other == v,
            });
            if ok {
                Ok(v.clone())
            } else {
                Err(format!("{label} can't be {}", pyfmt::repr(v)))
            }
        }
        _ => Ok(Value::String(pyfmt::str_of(v))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(t: &str) -> Value {
        match t {
            "number" => {
                json!({"key": "memory_mb", "label": "Memory (MB)", "type": "number", "min": 32, "max": 1048576})
            }
            "cores" => {
                json!({"key": "cpu_cores", "label": "CPU cores", "type": "number", "min": 0.1, "max": 256})
            }
            "select" => json!({"key": "network", "label": "Network", "type": "select",
                               "options": [["off", "Off"], ["full", "Full"]]}),
            "bool" => json!({"key": "b", "label": "B", "type": "bool"}),
            _ => json!({"key": "proxy", "label": "Proxy", "type": "text"}),
        }
    }

    #[test]
    fn numbers() {
        assert_eq!(
            coerce_setting(&spec("number"), &json!("4096")),
            Ok(json!(4096))
        );
        assert_eq!(
            coerce_setting(&spec("number"), &json!(200.0)),
            Ok(json!(200))
        );
        assert_eq!(coerce_setting(&spec("cores"), &json!(0.5)), Ok(json!(0.5)));
        assert_eq!(
            coerce_setting(&spec("number"), &json!("lots")),
            Err("Memory (MB) must be a number".into())
        );
        assert_eq!(
            coerce_setting(&spec("number"), &json!(1)),
            Err("Memory (MB) must be between 32 and 1048576".into())
        );
        assert_eq!(
            coerce_setting(&spec("cores"), &json!(0)),
            Err("CPU cores must be between 0.1 and 256".into())
        );
        assert!(coerce_setting(&spec("number"), &json!(null)).is_err());
    }

    #[test]
    fn others() {
        assert_eq!(
            coerce_setting(&spec("select"), &json!("full")),
            Ok(json!("full"))
        );
        assert_eq!(
            coerce_setting(&spec("select"), &json!("lan")),
            Err("Network can't be 'lan'".into())
        );
        assert_eq!(coerce_setting(&spec("bool"), &json!("")), Ok(json!(false)));
        assert_eq!(coerce_setting(&spec("bool"), &json!(1)), Ok(json!(true)));
        assert_eq!(coerce_setting(&spec("text"), &json!(3)), Ok(json!("3")));
    }

    #[test]
    fn file_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tools.json");
        std::fs::write(&path, r#"{"disabled": ["b", "a"], "other": 1}"#).unwrap();
        let mut cfg = ToolsConfig::load(&path);
        assert!(!cfg.enabled("a") && cfg.enabled("c"));
        cfg.set_disabled(&["z".into(), "y".into(), "z".into()]);
        cfg.set_saved(
            "shell",
            json!({"memory_mb": 4096}).as_object().unwrap().clone(),
        );
        cfg.save(&path).unwrap();
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            back,
            json!({"disabled": ["y", "z"], "other": 1, "settings": {"shell": {"memory_mb": 4096}}})
        );
        std::fs::write(&path, "not json").unwrap();
        assert!(ToolsConfig::load(&path).enabled("y"));
    }
}
