//! The guard's two files in the session's guard folder, in the formats the old guard
//! (guard_addon.py) wrote, since the server and the UI read them:
//!
//! - `guard.jsonl`: one line per event (`ev`: start, request, violation, telemetry_off,
//!   telemetry_on, error, tls_failed), with what and why, no bodies and no tokens.
//! - `guard-state.json`: the summary, with `at` (when it was written) and `pid`.
//!
//! Lines are written exactly as Python's `json.dumps` did (`", "` and `": "` between items,
//! non-ASCII as `\uXXXX`), so old and new lines read the same to anything.
//!
//! The writes happen on a thread of their own, in the order the guard made them, so a slow
//! disk never holds up the proxy's tasks; [`Journal::sync`] waits until everything sent so far
//! is written (the proxy waits for it before it answers, as the old guard wrote before it
//! answered). A write that fails is reported in the server's log and never changes a decision.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::policy::Summary;

pub const LOG_FILE: &str = "guard.jsonl";
pub const STATE_FILE: &str = "guard-state.json";

/// Seconds since the epoch.
pub(crate) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `round(time.time(), 3)`, as the old log's `t`.
fn t_now() -> f64 {
    (now() * 1000.0).round() / 1000.0
}

/// The first `n` characters (the old log's `[:200]`).
pub(crate) fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// One line of guard.jsonl (`t` is added when it's logged).
#[derive(Debug, Serialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub(crate) enum Event<'a> {
    Start,
    Request {
        verdict: &'a str,
        kind: &'a str,
        reason: &'a str,
        method: &'a str,
        host: &'a str,
        path: String,
        bytes: u64,
    },
    Violation {
        reason: &'a str,
    },
    TelemetryOff {
        detail: &'a str,
    },
    TelemetryOn {
        detail: &'a str,
    },
    Error {
        host: &'a str,
        path: String,
        error: String,
    },
    TlsFailed {
        sni: Option<&'a str>,
        error: String,
    },
}

#[derive(Serialize)]
struct Stamped<'a> {
    #[serde(flatten)]
    event: &'a Event<'a>,
    t: f64,
}

#[derive(Serialize)]
struct StateFile<'a> {
    #[serde(flatten)]
    summary: &'a Summary,
    at: f64,
    pid: u32,
}

enum Op {
    Line(String),
    State(Box<Summary>),
    Sync(tokio::sync::oneshot::Sender<()>),
}

/// The writer of a guard's files.
pub(crate) struct Journal {
    tx: Mutex<Option<mpsc::Sender<Op>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Journal {
    pub(crate) fn open(dir: &Path) -> io::Result<Journal> {
        fs::create_dir_all(dir)?;
        let (tx, rx) = mpsc::channel::<Op>();
        let dir = dir.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("guard-journal".into())
            .spawn(move || write_loop(&dir, rx))?;
        Ok(Journal {
            tx: Mutex::new(Some(tx)),
            thread: Mutex::new(Some(thread)),
        })
    }

    fn send(&self, op: Op) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(op);
        }
    }

    /// Appends an event to guard.jsonl.
    pub(crate) fn log(&self, event: &Event<'_>) {
        match py_json(&Stamped { event, t: t_now() }) {
            Ok(line) => self.send(Op::Line(line)),
            Err(e) => tracing::warn!(error = %e, "guard: couldn't write a log line"),
        }
    }

    /// Writes guard-state.json.
    pub(crate) fn save(&self, summary: Summary) {
        self.send(Op::State(Box::new(summary)));
    }

    /// Waits until everything logged and saved so far is written.
    pub(crate) async fn sync(&self) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send(Op::Sync(tx));
        let _ = rx.await;
    }

    /// Writes what's left and stops the writer.
    pub(crate) async fn close(&self) {
        drop(self.tx.lock().unwrap_or_else(|e| e.into_inner()).take());
        let thread = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(t) = thread {
            let _ = tokio::task::spawn_blocking(move || t.join()).await;
        }
    }
}

fn write_loop(dir: &Path, rx: mpsc::Receiver<Op>) {
    let log = dir.join(LOG_FILE);
    let state = dir.join(STATE_FILE);
    let tmp: PathBuf = dir.join(format!("{STATE_FILE}.tmp"));
    for op in rx {
        let r = match op {
            // Opened for each line, as the old guard did, so a log the server moves or removes
            // is simply started again.
            Op::Line(line) => OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
                .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes())),
            Op::State(summary) => py_json(&StateFile {
                summary: &summary,
                at: now(),
                pid: std::process::id(),
            })
            .and_then(|text| fs::write(&tmp, text))
            .and_then(|()| fs::rename(&tmp, &state)),
            Op::Sync(done) => {
                let _ = done.send(());
                Ok(())
            }
        };
        if let Err(e) = r {
            tracing::warn!(dir = %dir.display(), error = %e, "guard: couldn't write its files");
        }
    }
}

/// JSON as Python's `json.dumps` writes it by default.
pub(crate) fn py_json<T: Serialize>(v: &T) -> io::Result<String> {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PyFormatter);
    v.serialize(&mut ser).map_err(io::Error::other)?;
    String::from_utf8(out).map_err(io::Error::other)
}

struct PyFormatter;

impl serde_json::ser::Formatter for PyFormatter {
    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
    // ensure_ascii: everything outside printable ASCII as \uXXXX (UTF-16, lowercase hex).
    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        w: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut units = [0u16; 2];
        for c in fragment.chars() {
            if (' '..='~').contains(&c) {
                w.write_all(&[c as u8])?;
            } else {
                for u in c.encode_utf16(&mut units) {
                    write!(w, "\\u{u:04x}")?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_as_python_wrote_them() {
        let ev = Event::Request {
            verdict: "block",
            kind: "telemetry",
            reason: "telemetry upload",
            method: "POST",
            host: "play.googleapis.com",
            path: "/log".into(),
            bytes: 1,
        };
        let line = py_json(&Stamped {
            event: &ev,
            t: 1734567890.123,
        })
        .unwrap();
        // json.dumps({"ev": "request", ...}) in Python 3
        assert_eq!(
            line,
            r#"{"ev": "request", "verdict": "block", "kind": "telemetry", "reason": "telemetry upload", "method": "POST", "host": "play.googleapis.com", "path": "/log", "bytes": 1, "t": 1734567890.123}"#
        );
        assert_eq!(
            py_json(&Stamped {
                event: &Event::Start,
                t: 1.5
            })
            .unwrap(),
            r#"{"ev": "start", "t": 1.5}"#
        );
        // json.dumps(["é", "\x7f", "😀", "\n"])
        assert_eq!(
            py_json(&["é", "\x7f", "😀", "\n"]).unwrap(),
            r#"["\u00e9", "\u007f", "\ud83d\ude00", "\n"]"#
        );
        let tls = Event::TlsFailed {
            sni: None,
            error: "x".into(),
        };
        assert_eq!(
            py_json(&Stamped {
                event: &tls,
                t: 2.0
            })
            .unwrap(),
            r#"{"ev": "tls_failed", "sni": null, "error": "x", "t": 2.0}"#
        );
    }

    #[test]
    fn state_as_python_wrote_it() {
        let s = Summary::default();
        let text = py_json(&StateFile {
            summary: &s,
            at: 3.25,
            pid: 7,
        })
        .unwrap();
        assert_eq!(
            text,
            r#"{"telemetry_ok": false, "telemetry_on": false, "checked_at": null, "violation": null, "counts": {}, "colab": false, "signin": false, "at": 3.25, "pid": 7}"#
        );
    }
}
