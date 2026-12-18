//! Small helpers for the JSON the API and the data folder use.

use serde_json::Value;

/// `v[key]` as a string, or "" (as Python's `str(d.get(key) or "")`).
pub fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Python's truthiness, for values read from stored JSON.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Parses stored JSON text, falling back to `default` (as the old server's `json.loads(x or "[]")`).
pub fn parse_or(text: Option<&str>, default: Value) -> Value {
    text.filter(|t| !t.trim().is_empty())
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or(default)
}
