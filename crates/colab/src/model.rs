//! What Colab's page answers, read into our own types, and what the UI is shown.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

/// Why Colab couldn't be read: the kind tells the UI (and the poll loop) what to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorKind {
    /// Colab's own answer, or something unexpected: tried again on schedule.
    Error,
    /// Not signed in to Google as the account, or the account isn't found: waits for you.
    Signin,
    /// No account set in Settings › Code, or not an email: waits for you.
    Account,
    /// The extension isn't connected: tried again when it connects.
    Offline,
}

/// An error as the UI shows it: `{"kind", "message"}`.
#[derive(Debug, Clone, PartialEq, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct ColabError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ColabError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Error, message)
    }
    pub fn signin(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Signin, message)
    }
    pub fn account(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Account, message)
    }
    pub fn offline(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Offline, message)
    }
}

/// The account's compute units (`/tun/m/ccu-info`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub balance: Option<f64>,
    /// Units used per hour, at the runtimes running now.
    pub rate: Option<f64>,
    pub gpus: Vec<String>,
    pub tpus: Vec<String>,
}

/// A runtime of the account (`/tun/m/assignments`).
#[derive(Debug, Clone, PartialEq)]
pub struct Runtime {
    pub endpoint: String,
    pub variant: Option<String>,
    pub accelerator: Option<String>,
    pub shape: Option<String>,
}

/// A runtime as kept: when it was seen, and the units it used.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuntimeRow {
    pub endpoint: String,
    pub variant: Option<String>,
    pub accelerator: Option<String>,
    pub shape: Option<String>,
    pub first_seen: f64,
    pub last_seen: f64,
    pub ended: Option<f64>,
    pub units: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Used {
    pub day: f64,
    pub week: f64,
    pub month: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DayUse {
    /// The local date, `YYYY-MM-DD`.
    pub date: String,
    pub units: f64,
}

/// Everything the UI shows of Colab (`GET /api/colab`, and `{"type": "colab"}` pushes).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ColabState {
    /// The account in Settings › Code.
    pub account: Option<String>,
    /// The account the page last showed.
    pub account_seen: Option<String>,
    /// The account's number among those signed in to Google, once found.
    pub authuser: Option<i64>,
    pub checked_at: Option<f64>,
    pub error: Option<ColabError>,
    pub balance: Option<f64>,
    pub rate: Option<f64>,
    pub hours_left: Option<f64>,
    pub gpus: Vec<String>,
    pub tpus: Vec<String>,
    pub running: Vec<RuntimeRow>,
    /// More than one runtime runs: what each used is the drop split evenly.
    pub split_estimate: bool,
    pub ended: Vec<RuntimeRow>,
    pub used: Used,
    pub by_day: Vec<DayUse>,
}

/// An email, roughly: what the account setting must be.
pub static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^@\s]+@[^@\s]+\.[^@\s]+$").expect("valid regex"));

/// What `colab_read` brought back: `{"ccu": {...}, "assignments": {"assignments": [...]}}`.
pub fn parse(r: &Value) -> Result<(Info, Vec<Runtime>), ColabError> {
    let (Some(ccu), Some(listed)) = (
        r.get("ccu").filter(|v| v.is_object()),
        r.get("assignments").filter(|v| v.is_object()),
    ) else {
        return Err(ColabError::error(
            "Colab's answer doesn't look as expected (ccu-info, assignments)",
        ));
    };
    let strings = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_array)
            .map(|a| a.iter().map(py_str).collect())
            .unwrap_or_default()
    };
    let info = Info {
        balance: number(ccu.get("currentBalance")),
        rate: number(ccu.get("consumptionRateHourly")),
        gpus: strings(ccu.get("eligibleGpus")),
        tpus: strings(ccu.get("eligibleTpus")),
    };
    let runtimes = listed
        .get("assignments")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|a| jardin_core::json::truthy(a.get("endpoint")))
        .map(|a| Runtime {
            endpoint: py_str(&a["endpoint"]),
            variant: label(a.get("variant"), &VARIANT_NUMBERS, &VARIANT_NAMES),
            accelerator: a
                .get("accelerator")
                .filter(|v| jardin_core::json::truthy(Some(v)))
                .map(py_str),
            shape: label(a.get("machineShape"), &SHAPE_NUMBERS, &SHAPE_NAMES),
        })
        .collect();
    Ok((info, runtimes))
}

const VARIANT_NUMBERS: [(i64, &str); 3] = [(0, "CPU"), (1, "GPU"), (2, "TPU")];
const VARIANT_NAMES: [(&str, &str); 3] = [("DEFAULT", "CPU"), ("GPU", "GPU"), ("TPU", "TPU")];
const SHAPE_NUMBERS: [(i64, &str); 2] = [(0, "Standard"), (1, "High-RAM")];
const SHAPE_NAMES: [(&str, &str); 2] = [("STANDARD", "Standard"), ("HIGHMEM", "High-RAM")];

/// Colab's enum, a number or a name (in any case), as the UI names it; an unknown one as it is.
fn label(v: Option<&Value>, numbers: &[(i64, &str)], names: &[(&str, &str)]) -> Option<String> {
    let v = v.filter(|v| !v.is_null() && v.as_str() != Some(""))?;
    // 1 and 1.0 are the same number, as in Python; the string "1" is a name.
    let by_number = v
        .as_f64()
        .filter(|f| f.fract() == 0.0)
        .and_then(|f| numbers.iter().find(|(k, _)| *k as f64 == f));
    let upper = py_str(v).to_uppercase();
    let name = by_number
        .map(|(_, n)| *n)
        .or_else(|| names.iter().find(|(k, _)| *k == upper).map(|(_, n)| *n));
    Some(name.map_or_else(|| py_str(v), str::to_string))
}

/// A number, or a string of one (as Python's `float(v)`).
pub(crate) fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// A value as text (as Python's `str(v)` for what JSON holds).
pub(crate) fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// Rounded to 3 decimals, as the UI shows units.
pub(crate) fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn colabs_answer_read() {
        let r = json!({
            "ccu": {"currentBalance": "12.5", "consumptionRateHourly": 1.76, "eligibleGpus": ["T4", 100], "eligibleTpus": null},
            "assignments": {"assignments": [
                {"endpoint": "gpu-1", "variant": 1, "accelerator": "T4", "machineShape": 0},
                {"endpoint": "tpu-1", "variant": "TPU", "accelerator": "", "machineShape": "HIGHMEM"},
                {"endpoint": "odd", "variant": "quantum", "machineShape": 7},
                {"endpoint": ""},
                "not a runtime"
            ]}
        });
        let (info, rts) = parse(&r).unwrap();
        assert_eq!(
            info,
            Info {
                balance: Some(12.5),
                rate: Some(1.76),
                gpus: vec!["T4".into(), "100".into()],
                tpus: vec![]
            }
        );
        assert_eq!(rts.len(), 3);
        assert_eq!(
            (
                rts[0].variant.as_deref(),
                rts[0].accelerator.as_deref(),
                rts[0].shape.as_deref()
            ),
            (Some("GPU"), Some("T4"), Some("Standard"))
        );
        assert_eq!(
            (
                rts[1].variant.as_deref(),
                rts[1].accelerator.as_deref(),
                rts[1].shape.as_deref()
            ),
            (Some("TPU"), None, Some("High-RAM"))
        );
        assert_eq!(
            (rts[2].variant.as_deref(), rts[2].shape.as_deref()),
            (Some("quantum"), Some("7"))
        );
        assert_eq!(
            parse(&json!({"ccu": {}})).unwrap_err().kind,
            ErrorKind::Error
        );
    }

    #[test]
    fn emails() {
        assert!(EMAIL.is_match("me@example.com"));
        assert!(!EMAIL.is_match("not an email"));
        assert!(!EMAIL.is_match("me@example"));
    }
}
