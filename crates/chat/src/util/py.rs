//! What the data, the extension and the other programs saw from the Python server, written the
//! same way here: `json.dumps`' spacing, `urllib.parse.quote`, `str()`, `repr()`,
//! `posixpath.normpath` and file types by name.
//!
//! These matter where text leaves the server and someone compares it: a function response typed
//! into AI Studio, a replayed transcript, a download's file name, an error message.

use std::io;

use serde_json::{Map, Value};

/// Python's `json.dumps(v, ensure_ascii=False)`: `", "` and `": "` between items.
pub fn dumps(v: &Value) -> String {
    write_with(v, PyFormatter)
}

/// `json.dumps(v, sort_keys=True)`: keys sorted at every level, for hashing and comparing.
pub fn dumps_sorted(v: &Value) -> String {
    dumps(&sorted(v))
}

/// `json.dumps(v, indent=2, ensure_ascii=False)`, which is serde_json's pretty form.
pub fn dumps_indent(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::with_capacity(m.len());
            for k in keys {
                out.insert(k.clone(), sorted(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn write_with<F: serde_json::ser::Formatter>(v: &Value, f: F) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, f);
    if serde::Serialize::serialize(v, &mut ser).is_err() {
        return String::new();
    }
    String::from_utf8(out).unwrap_or_default()
}

struct PyFormatter;

impl serde_json::ser::Formatter for PyFormatter {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
}

/// Python's `str(x)` for a JSON value (`None`, `True`, numbers as written).
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => py_repr(other),
    }
}

/// Python's `repr(x)` for a JSON value: strings in single quotes (double when they hold a
/// single quote and no double one), as error messages quote what they got.
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => {
            let q = if s.contains('\'') && !s.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut out = String::with_capacity(s.len() + 2);
            out.push(q);
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == q => {
                        out.push('\\');
                        out.push(c);
                    }
                    c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                        out.push_str(&format!("\\x{:02x}", c as u32))
                    }
                    c => out.push(c),
                }
            }
            out.push(q);
            out
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => py_str(other),
    }
}

/// `urllib.parse.quote(s)`: UTF-8, everything but letters, digits, `_.-~` and `/` escaped.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `urllib.parse.unquote(s)`: `%XX` sequences decoded as UTF-8, broken ones left as they are.
pub fn unquote(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `posixpath.normpath(p)`.
pub fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let initial = if path.starts_with("//") && !path.starts_with("///") {
        2
    } else if path.starts_with('/') {
        1
    } else {
        0
    };
    let mut comps: Vec<&str> = Vec::new();
    for c in path.split('/') {
        if c.is_empty() || c == "." {
            continue;
        }
        if c != ".." || (initial == 0 && comps.is_empty()) || comps.last() == Some(&"..") {
            comps.push(c);
        } else if !comps.is_empty() {
            comps.pop();
        }
    }
    let out = format!("{}{}", "/".repeat(initial), comps.join("/"));
    if out.is_empty() { ".".into() } else { out }
}

/// `posixpath.join(a, b)`.
pub fn join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

/// The last part of a path (`posixpath.basename`).
pub fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// A file's type by its name, as Python's `mimetypes.guess_type` answers for the files models
/// and batches have (its table differs between systems, so the common ones are fixed here).
pub fn guess_type(name: &str) -> Option<String> {
    let base = basename(name);
    let ext = base.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    let fixed = match ext.as_str() {
        "md" | "markdown" => Some("text/markdown"),
        "py" => Some("text/x-python"),
        "js" | "mjs" => Some("text/javascript"),
        "json" => Some("application/json"),
        "xml" => Some("application/xml"),
        "html" | "htm" => Some("text/html"),
        "svg" => Some("image/svg+xml"),
        "csv" => Some("text/csv"),
        "txt" => Some("text/plain"),
        "sh" => Some("text/x-sh"),
        "c" => Some("text/x-csrc"),
        "h" => Some("text/x-chdr"),
        "cpp" | "cc" | "cxx" => Some("text/x-c++src"),
        "java" => Some("text/x-java"),
        "css" => Some("text/css"),
        "yaml" | "yml" => Some("application/yaml"),
        "sql" => Some("application/sql"),
        "tex" => Some("text/x-tex"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "pdf" => Some("application/pdf"),
        _ => None,
    };
    fixed
        .map(str::to_string)
        .or_else(|| mime_guess::from_ext(&ext).first_raw().map(str::to_string))
}

/// The extension for an image type (`mimetypes.guess_extension`, with `.jpg` for JPEG).
pub fn image_extension(mime: &str) -> &'static str {
    match mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "image/jpeg" | "image/jpg" | "image/pjpeg" => ".jpg",
        "image/webp" => ".webp",
        "image/gif" => ".gif",
        "image/svg+xml" => ".svg",
        "image/bmp" => ".bmp",
        "image/avif" => ".avif",
        "image/heic" => ".heic",
        "image/tiff" => ".tiff",
        _ => ".png",
    }
}

/// Python's `str.strip()` with characters: `s.strip("\"'")`.
pub fn strip_chars<'a>(s: &'a str, chars: &[char]) -> &'a str {
    s.trim_matches(|c| chars.contains(&c))
}

/// The first `n` characters (Python's `s[:n]`).
pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Python's `len(s)`: characters, not bytes.
pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Python's `int(x)` for a JSON value: whole numbers, floats cut toward zero, booleans, and
/// text holding a whole number.
pub fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.trunc() as i64)
        }),
        Value::String(s) => s.trim().replace('_', "").parse::<i64>().ok(),
        _ => None,
    }
}

/// Python's `float(x)` for a JSON value.
pub fn py_float(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().replace('_', "").parse::<f64>().ok(),
        _ => None,
    }
}

/// Python's `a or b` for JSON values.
pub fn or<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    if jardin_core::json::truthy(a) { a } else { b }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_like_python() {
        assert_eq!(
            dumps(&json!({"a": 1, "b": [1, 2], "c": "é"})),
            r#"{"a": 1, "b": [1, 2], "c": "é"}"#
        );
        assert_eq!(
            dumps_sorted(&json!({"b": 1, "a": {"d": 1, "c": 2}})),
            r#"{"a": {"c": 2, "d": 1}, "b": 1}"#
        );
        assert_eq!(dumps(&json!(null)), "null");
        assert_eq!(
            dumps_indent(&json!([{"a": []}])),
            "[\n  {\n    \"a\": []\n  }\n]"
        );
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("a b/ü.txt"), "a%20b/%C3%BC.txt");
        assert_eq!(unquote("a%20b%2F%C3%BC%zz%"), "a b/ü%zz%");
        assert_eq!(py_repr(&json!("x")), "'x'");
        assert_eq!(py_repr(&json!("it's")), "\"it's\"");
        assert_eq!(py_repr(&Value::Null), "None");
        assert_eq!(py_str(&json!(true)), "True");
    }

    #[test]
    fn paths() {
        assert_eq!(normpath("./a//b/../c/"), "a/c");
        assert_eq!(normpath("../x"), "../x");
        assert_eq!(normpath("a/../.."), "..");
        assert_eq!(normpath("/a/../../b"), "/b");
        assert_eq!(normpath(""), ".");
        assert_eq!(join("prompts/1", "x.md"), "prompts/1/x.md");
        assert_eq!(join("p", "/abs"), "/abs");
        assert_eq!(guess_type("a/b.PNG").as_deref(), Some("image/png"));
        assert_eq!(guess_type("noext"), None);
    }

    #[test]
    fn numbers() {
        assert_eq!(py_int(&json!("5")), Some(5));
        assert_eq!(py_int(&json!(5.9)), Some(5));
        assert_eq!(py_int(&json!(true)), Some(1));
        assert_eq!(py_int(&json!("5.5")), None);
        assert_eq!(py_float(&json!("2.5")), Some(2.5));
        assert_eq!(py_int(&Value::Null), None);
    }
}
