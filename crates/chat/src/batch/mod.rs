//! Batch archives, format `aistudio-batch/1` (agreed with Image Studio; keep it unchanged).
//!
//! An archive is a `.tar.gz` of one folder `<name>/`, sealed as [`archive`] describes.
//! `<name>/batch.json`:
//!
//! ```json
//! {"format": "aistudio-batch/1", "id": "...", "title": "...",
//!  "settings": {"model": str|null, "thinking": str|null, "tools": [switch labels]|null,
//!               "maxOutputTokens": int|null, "controls": {"<kind>:<label>": value}|null},
//!  "system": "path"|null, "schema": "path"|null,
//!  "conversations": [{"id": "...", "message": "path", "attachments": ["path", ...], "dir": "path"}]}
//! ```
//!
//! Paths are relative to `<name>/`. Text files may contain `{{path}}`, replaced by that file's
//! text (trailing newlines trimmed, as they are for the message and system files themselves),
//! looked up in the conversation's `dir` first and then at the top. Results are written to
//! `<name>/results/<id>.json` and the whole folder is packed and sealed again with the same key
//! ([`export`]). The key is never stored.

pub mod archive;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Map, Value, json};

use crate::util::py;

pub const FORMAT: &str = "aistudio-batch/1";

/// AI Studio's tool switches a batch can name, besides those read from the page.
pub const TOOL_LABELS: [&str; 5] = [
    "Structured outputs",
    "Code execution",
    "Function calling",
    "Grounding with Google Search",
    "Browse the url context",
];

/// Why an archive can't be used, in words for the person importing it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BatchError(pub String);

/// One conversation, ready to become a chat.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    pub id: String,
    pub message: String,
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

/// A batch, opened and read.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub root: String,
    pub manifest: Value,
    /// Chat settings to lay over the defaults.
    pub settings: Map<String, Value>,
    pub conversations: Vec<Conversation>,
    pub warnings: Vec<String>,
}

static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([^{}]+?)\s*\}\}").unwrap());

fn text_of(files: &BTreeMap<String, Vec<u8>>, path: &str) -> Result<String, BatchError> {
    let data = files
        .get(path)
        .ok_or_else(|| BatchError(format!("Missing file in archive: {path}")))?;
    String::from_utf8(data.clone()).map_err(|_| BatchError(format!("Not UTF-8 text: {path}")))
}

/// A text file with its `{{path}}` placeholders filled in.
fn render(
    files: &BTreeMap<String, Vec<u8>>,
    path: &str,
    conv_dir: Option<&str>,
    warnings: &mut Vec<String>,
    depth: usize,
) -> Result<String, BatchError> {
    let text = text_of(files, path)?;
    if depth > 8 {
        return Err(BatchError(format!(
            "Placeholders nest too deeply in {path}"
        )));
    }
    let mut err = None;
    let out = PLACEHOLDER.replace_all(&text, |c: &Captures| {
        let reference = &c[1];
        let mut candidates = Vec::new();
        if let Some(d) = conv_dir.filter(|d| !d.is_empty()) {
            candidates.push(py::join(d, reference));
        }
        candidates.push(reference.to_string());
        for cand in candidates {
            let cand = py::normpath(&cand);
            if files.contains_key(&cand) {
                return match render(files, &cand, conv_dir, warnings, depth + 1) {
                    Ok(t) => t.trim_end_matches('\n').to_string(),
                    Err(e) => {
                        err.get_or_insert(e);
                        String::new()
                    }
                };
            }
        }
        warnings.push(format!(
            "{path}: no file for {{{{{reference}}}}}; left as is"
        ));
        c[0].to_string()
    });
    match err {
        Some(e) => Err(e),
        None => Ok(out.into_owned()),
    }
}

fn path_of(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The batch's settings as chat settings, to lay over the defaults.
fn settings_from_batch(
    manifest: &Map<String, Value>,
    files: &BTreeMap<String, Vec<u8>>,
    warnings: &mut Vec<String>,
    known_switches: &[String],
) -> Result<Map<String, Value>, BatchError> {
    let empty = Map::new();
    let s = manifest
        .get("settings")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let truthy = |v: Option<&Value>| jardin_core::json::truthy(v);
    let mut controls = Map::new();
    let mut texts = Map::new();
    let mut out = Map::new();
    if truthy(s.get("model")) {
        out.insert("model".into(), s["model"].clone());
    }
    if truthy(s.get("thinking")) {
        controls.insert("select:Thinking Level".into(), s["thinking"].clone());
    }
    if let Some(v) = s.get("maxOutputTokens").filter(|v| !v.is_null()) {
        let n = py::py_int(v).ok_or_else(|| {
            BatchError(format!(
                "maxOutputTokens must be a whole number, not {}",
                py::py_repr(v)
            ))
        })?;
        controls.insert("number:maxOutputTokens".into(), Value::from(n));
    }
    let schema = path_of(manifest.get("schema"));
    let mut tools: Option<Vec<String>> = match s.get("tools") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => Some(a.iter().map(py::py_str).collect()),
        Some(other) => {
            return Err(BatchError(format!(
                "settings.tools must be a list of switch labels, not {}",
                py::py_repr(other)
            )));
        }
    };
    if let Some(t) = tools
        .as_mut()
        .filter(|t| schema.is_some() && !t.iter().any(|x| x == "Structured outputs"))
    {
        t.push("Structured outputs".into());
    }
    if let Some(tools) = &tools {
        let labels: BTreeSet<String> = known_switches
            .iter()
            .cloned()
            .chain(TOOL_LABELS.iter().map(|s| s.to_string()))
            .chain(tools.iter().cloned())
            .collect();
        for label in labels {
            controls.insert(
                format!("switch:{label}"),
                Value::Bool(tools.contains(&label)),
            );
        }
    }
    if let Some(c) = s.get("controls").and_then(Value::as_object) {
        for (k, v) in c {
            controls.insert(k.clone(), v.clone());
        }
    }
    if let Some(system) = path_of(manifest.get("system")) {
        out.insert(
            "system".into(),
            Value::String(
                render(files, system, None, warnings, 0)?
                    .trim_end_matches('\n')
                    .to_string(),
            ),
        );
    }
    if let Some(schema) = schema {
        let text = render(files, schema, None, warnings, 0)?.trim().to_string();
        if let Err(e) = serde_json::from_str::<Value>(&text) {
            return Err(BatchError(format!("{schema} isn't valid JSON: {e}")));
        }
        texts.insert("Structured outputs".into(), Value::String(text));
        controls.insert("switch:Structured outputs".into(), Value::Bool(true));
    }
    out.insert("controls".into(), Value::Object(controls));
    out.insert("texts".into(), Value::Object(texts));
    Ok(out)
}

/// Opens and reads a batch: the manifest, the settings overlay and each conversation's message
/// (placeholders filled in) and attachments. `known_switches` are the switch labels read from
/// AI Studio, which a batch's `tools` turns on or off.
pub fn parse(data: &[u8], key: &str, known_switches: &[String]) -> Result<Parsed, BatchError> {
    let (root, files) = archive::read_tar(&archive::decrypt(data, key)?)?;
    let raw = files
        .get("batch.json")
        .ok_or_else(|| BatchError("The archive has no batch.json".into()))?;
    let manifest: Value = serde_json::from_slice(raw)
        .map_err(|e| BatchError(format!("batch.json isn't valid JSON: {e}")))?;
    let Some(m) = manifest.as_object() else {
        return Err(BatchError("batch.json isn't a JSON object".into()));
    };
    let format = m.get("format").cloned().unwrap_or(Value::Null);
    if format.as_str() != Some(FORMAT) {
        return Err(BatchError(format!(
            "Unsupported format {}; expected '{FORMAT}'",
            py::py_repr(&format)
        )));
    }
    let convs = m
        .get("conversations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if convs.is_empty() {
        return Err(BatchError("batch.json lists no conversations".into()));
    }
    let ids: Vec<Option<&str>> = convs
        .iter()
        .map(|c| c.get("id").and_then(Value::as_str))
        .collect();
    let unique: BTreeSet<&str> = ids.iter().flatten().copied().collect();
    if ids
        .iter()
        .any(|i| i.is_none_or(|i| i.is_empty() || i.contains('/')))
        || unique.len() != ids.len()
    {
        return Err(BatchError(
            "Conversation ids must be present, unique and contain no '/'".into(),
        ));
    }

    let mut warnings = Vec::new();
    let settings = settings_from_batch(m, &files, &mut warnings, known_switches)?;
    let mut out = Vec::with_capacity(convs.len());
    for c in &convs {
        let id = c
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let dir = c.get("dir").and_then(Value::as_str);
        let message = match path_of(c.get("message")) {
            Some(p) => render(&files, p, dir, &mut warnings, 0)?
                .trim_end_matches('\n')
                .to_string(),
            None => String::new(),
        };
        let mut attachments = Vec::new();
        for p in c
            .get("attachments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let p = py::py_str(p);
            let data = files
                .get(&p)
                .ok_or_else(|| BatchError(format!("Conversation {id}: missing attachment {p}")))?;
            attachments.push(Attachment {
                name: py::basename(&p).to_string(),
                mime: py::guess_type(&p).unwrap_or_else(|| "application/octet-stream".into()),
                data: data.clone(),
            });
        }
        if message.is_empty() && attachments.is_empty() {
            return Err(BatchError(format!(
                "Conversation {id} has neither a message nor attachments"
            )));
        }
        out.push(Conversation {
            id,
            message,
            attachments,
        });
    }
    warnings.sort();
    warnings.dedup();
    Ok(Parsed {
        root,
        manifest,
        settings,
        conversations: out,
        warnings,
    })
}

/// The original folder plus `results/<id>.json`, packed and sealed with the same key. Returns
/// the folder's name and the sealed archive.
pub fn export(
    data: &[u8],
    key: &str,
    results: &BTreeMap<String, Value>,
    mtime: u64,
) -> Result<(String, Vec<u8>), BatchError> {
    let (root, mut files) = archive::read_tar(&archive::decrypt(data, key)?)?;
    for (conv, result) in results {
        files.insert(
            format!("results/{conv}.json"),
            py::dumps_indent(result).into_bytes(),
        );
    }
    let tar = archive::write_tar(&root, &files, mtime)?;
    Ok((root, archive::encrypt(&tar, key)))
}

/// A result as `results/<id>.json` holds it.
#[allow(clippy::too_many_arguments)]
pub fn result_json(
    done: bool,
    text: &str,
    parsed: Value,
    error: Option<String>,
    model: Value,
    thinking: Value,
    tries: i64,
    ms: Value,
    at: String,
    plain: &str,
    warnings: Value,
    thoughts: Value,
) -> Value {
    json!({
        "status": if done { "done" } else { "failed" },
        "text": text,
        "json": parsed,
        "error": error,
        "model": model,
        "thinking": thinking,
        "tries": tries,
        "ms": ms,
        "at": at,
        "plain": if plain.is_empty() { Value::Null } else { Value::String(plain.into()) },
        "warnings": warnings,
        "thoughts": thoughts,
    })
}

#[cfg(test)]
mod tests;
