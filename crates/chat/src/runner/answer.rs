//! Waiting for an answer and reading it.
//!
//! A run is polled, never waited on in one long call. Each poll reads the run's turns; the
//! answer is taken once the site says the run is over and the text has stopped changing for a
//! while. On the way, a poll tells apart a model at work from a request in the site's queue
//! (whose time doesn't count towards the run timeout), notices errors, reloads and cut-off
//! streams, and hands function calls to the function loop ([`super::calls`]).
//!
//! The extension sends each turn's HTML; [`read_page`] reads it here (`jardin_pages`), so how a
//! site draws its answers is a server matter. The extension's own reading is the fallback.

use std::panic::AssertUnwindSafe;

use jardin_core::json::truthy;
use serde_json::{Map, Value, json};

use super::Runner;
use super::compose::NUDGE;
use super::pool::{SlotRef, lk};
use crate::extension::{Kind, RunError, RunResult};
use crate::limits::classify;
use crate::provider::{Provider, capitalized};
use crate::settings::RunnerSettings;
use crate::tasks::panic_text;
use crate::util::py;

/// An answer as a run produced it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub text: String,
    pub plain: String,
    pub hidden: bool,
    pub via: Value,
    pub sources: Value,
    pub widgets: Vec<Value>,
    pub images: i64,
    pub model_turns: Option<i64>,
    pub calls: Vec<Value>,
    pub nudged: bool,
    pub queued_ms: i64,
    pub tokens: Option<Value>,
    pub thoughts: String,
    pub image_files: Vec<String>,
    pub widget_retried: Option<Vec<Value>>,
}

/// What `startRun` answered: the run's first turn is after `before`.
#[derive(Debug, Clone)]
pub struct Start {
    pub page_id: Value,
    pub before: i64,
    pub pre_errors: Vec<String>,
    pub errors: Vec<String>,
    /// The mode the run was sent in, as the page names it, where the site may switch it by
    /// itself: each poll must still name it.
    pub mode: Option<String>,
}

impl Start {
    pub fn from(v: &Value) -> Self {
        let strings = |k: &str| {
            v.get(k)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(py::py_str)
                .collect()
        };
        Self {
            page_id: v.get("pageId").cloned().unwrap_or(Value::Null),
            before: v.get("before").and_then(py::py_int).unwrap_or(0),
            pre_errors: strings("preErrors"),
            errors: strings("errors"),
            mode: None,
        }
    }

    pub fn with_mode(mut self, mode: Option<String>) -> Self {
        self.mode = mode;
        self
    }
}

/// A poll that shows another mode than the run was sent in: the site switched the model during
/// the answer. A poll that can't read the mode (None) shows no switch.
pub fn mode_switch(start: &Start, poll: &Map<String, Value>) -> Option<String> {
    let want = start.mode.as_deref()?;
    let now = poll.get("mode")?.as_str().filter(|m| !m.is_empty())?;
    (now != want).then(|| now.to_string())
}

/// How long to wait between polls: 0.6 s, longer as the answer grows (up to 4 s from 700,000
/// characters). Every poll copies the whole answer in the page, the extension and the UI, so a
/// huge one read twice a second ate memory faster than it was freed.
pub fn poll_gap(text: &str) -> f64 {
    (text.len() as f64 / 175_000.0).clamp(0.6, 4.0)
}

fn norm(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reads a poll's answer from the turns' HTML here; the extension's reading stays the fallback,
/// for an extension that sends no HTML or a page this can't read.
pub fn read_page(p: &dyn Provider, poll: Value) -> Value {
    let Value::Object(poll) = poll else {
        return poll;
    };
    let Some(turns) = poll.get("turns").and_then(Value::as_array) else {
        return Value::Object(poll);
    };
    let html: Vec<String> = turns.iter().map(py::py_str).collect();
    let id = p.id();
    let read = std::panic::catch_unwind(AssertUnwindSafe(|| jardin_pages::read(id, &html)));
    let read = match read {
        Ok(Ok(Value::Object(r))) => r,
        Ok(Ok(_)) => {
            tracing::error!(
                "couldn't read the {id} page here (not an object); using the extension's reading"
            );
            return Value::Object(poll);
        }
        Ok(Err(e)) => {
            tracing::error!("couldn't read the {id} page here; using the extension's reading: {e}");
            return Value::Object(poll);
        }
        Err(panic) => {
            tracing::error!(
                "couldn't read the {id} page here; using the extension's reading: {}",
                panic_text(&*panic)
            );
            return Value::Object(poll);
        }
    };
    let mut out = poll.clone();
    for k in [
        "text",
        "plain",
        "via",
        "turnError",
        "turnChars",
        "thoughtChars",
        "finished",
        "sources",
    ] {
        if let Some(v) = read.get(k) {
            out.insert(k.into(), v.clone());
        }
    }
    p.read_poll(&poll, &read, &mut out);
    out.remove("turns");
    Value::Object(out)
}

/// The reasoning of a run, read here from the turns' HTML when the extension sent it.
pub fn read_thoughts(p: &dyn Provider, th: &Value) -> String {
    let fallback = th
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(turns) = th.get("turns").and_then(Value::as_array) else {
        return fallback;
    };
    let html: Vec<String> = turns.iter().map(py::py_str).collect();
    let id = p.id();
    match std::panic::catch_unwind(AssertUnwindSafe(|| jardin_pages::read(id, &html))) {
        Ok(Ok(r)) => match r.get("thoughts") {
            None => fallback,
            Some(Value::Null) => String::new(),
            Some(t) => py::py_str(t),
        },
        Ok(Err(e)) => {
            tracing::error!("couldn't read the reasoning here: {e}");
            fallback
        }
        Err(panic) => {
            tracing::error!("couldn't read the reasoning here: {}", panic_text(&*panic));
            fallback
        }
    }
}

fn error_from(text: &str) -> RunError {
    RunError::new(classify(text).unwrap_or(Kind::Unavailable), text)
}

impl Runner {
    pub(crate) async fn poll(&self, s: &SlotRef, before: i64, timeout: f64) -> RunResult<Value> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let p = self.provider(&provider);
        let raw = self
            .cmd("poll", json!({"before": before}), timeout, Some(tid))
            .await?;
        Ok(read_page(&*p, raw))
    }

    /// Polls the run until its answer is there (answering function calls on the way).
    pub(crate) async fn wait_answer(
        &self,
        s: &SlotRef,
        mid: &str,
        start: &Start,
        cfg: &RunnerSettings,
    ) -> RunResult<Answer> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let p = self.provider(&provider);
        let t0 = self.now();
        let mut errors: Vec<String> = start
            .errors
            .iter()
            .filter(|e| classify(e).is_some())
            .cloned()
            .collect();
        let mut last_text: Option<String> = None;
        let mut plain = String::new();
        let mut changed_at = t0;
        let mut stopped_at: Option<f64> = None;
        let mut poll_failures = 0;
        let mut hidden = false;
        let stable = cfg.stable_ms as f64 / 1000.0;
        // Function calls: this run's calls answered so far, with their answers.
        let mut answered: Vec<Value> = Vec::new();
        let mut rounds = 0;
        let (mut calls_seen, mut calls_changed_at) = ("[]".to_string(), t0);
        let mut nudged = false;
        // "Thinking" shows both while the model works and while the request waits in the site's
        // queue; a poll tells them apart. Queue time isn't run time.
        let (mut queued_total, mut queued_since) = (0.0f64, None::<f64>);
        self.set_state("running", "Waiting for the answer");

        loop {
            if self.cancel_requested(mid) {
                self.try_stop(tid).await;
                return Err(RunError::new(Kind::Cancelled, "Cancelled"));
            }
            let in_queue = queued_total + queued_since.map_or(0.0, |q| self.now() - q);
            if self.now() - t0 - in_queue > cfg.run_timeout as f64 {
                self.try_stop(tid).await;
                return Err(RunError::new(
                    Kind::Timeout,
                    format!(
                        "No complete answer after {}s; the run was stopped",
                        cfg.run_timeout
                    ),
                ));
            }
            let poll = match self.poll(s, start.before, 10.0).await {
                Ok(v) => {
                    poll_failures = 0;
                    v
                }
                Err(e) => {
                    poll_failures += 1;
                    if matches!(e.kind, Kind::Offline | Kind::Tab) || poll_failures >= 5 {
                        return Err(RunError::new(
                            Kind::Network,
                            format!(
                                "Lost contact with the {} tab during the run: {}",
                                p.noun(),
                                e.message
                            ),
                        ));
                    }
                    self.sleep(1.0).await;
                    continue;
                }
            };
            let empty = Map::new();
            let pm = poll.as_object().unwrap_or(&empty);
            let get = |k: &str| pm.get(k);
            if get("pageId").unwrap_or(&Value::Null) != &start.page_id {
                return Err(RunError::new(
                    Kind::Network,
                    format!("The {} page reloaded during the run", p.noun()),
                ));
            }
            if let Some(now) = mode_switch(start, pm) {
                self.try_stop(tid).await;
                return Err(RunError::new(
                    Kind::ModelSwitched,
                    format!(
                        "{} switched from {} to {now} during the answer, so the answer was discarded and the run stopped",
                        capitalized(p.label()),
                        start.mode.as_deref().unwrap_or("")
                    ),
                ));
            }
            let turn_error = get("turnError").filter(|v| truthy(Some(v))).map(py::py_str);
            if truthy(get("queued")) && !truthy(get("errors")) && turn_error.is_none() {
                let now = self.now();
                let since = *queued_since.get_or_insert(now);
                let waited = now - since;
                if waited > cfg.queue_timeout as f64 {
                    self.try_stop(tid).await;
                    return Err(RunError::new(
                        Kind::Unavailable,
                        format!(
                            "{} kept the request in its queue for {} min without starting it, so it was stopped",
                            capitalized(p.label()),
                            (waited / 60.0).floor() as i64
                        ),
                    ));
                }
                self.set_state(
                    "queued",
                    &format!(
                        "Queued by {} for {}m{:02}s: the model hasn't started on it yet",
                        p.label(),
                        (waited / 60.0).floor() as i64,
                        (waited % 60.0).floor() as i64
                    ),
                );
                changed_at = now;
                self.sleep(1.0).await;
                continue;
            }
            if let Some(since) = queued_since.take() {
                queued_total += self.now() - since;
                tracing::info!(
                    "message {mid} waited {queued_total:.0} s in {}'s queue",
                    p.label()
                );
                self.set_state("running", "Waiting for the answer");
            }
            hidden = hidden || truthy(get("hidden"));
            for e in get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(py::py_str)
            {
                if !start.pre_errors.contains(&e) && !errors.contains(&e) && classify(&e).is_some()
                {
                    errors.push(e);
                }
            }
            let text = py::or(get("text"), get("plain"))
                .map(py::py_str)
                .unwrap_or_default();
            if let Some(pl) = get("plain").filter(|v| truthy(Some(v))) {
                plain = py::py_str(pl);
            }
            let t = self.now();
            if last_text.as_deref() != Some(text.as_str()) {
                last_text = Some(text.clone());
                changed_at = t;
                self.live.set_text(mid, &text);
                self.ui.partial(mid, &text, &answered);
            }
            let calls: Vec<Value> = get("calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let seen = py::dumps_sorted(&Value::Array(calls.clone()));
            if seen != calls_seen {
                calls_seen = seen;
                calls_changed_at = t;
            }
            let running = truthy(get("running"));

            // A hidden tab may draw the answer slowly, so give it longer to settle.
            let settle = stable * if truthy(get("hidden")) { 3.0 } else { 1.0 };
            if calls.len() > answered.len() && (!running || truthy(get("awaitingResponse"))) {
                // The model waits for function responses. Let the calls settle, then answer them.
                if let Some(e) = &turn_error {
                    return Err(error_from(e));
                }
                if t - calls_changed_at >= settle.min(1.0) {
                    if rounds >= cfg.max_function_rounds {
                        self.try_stop(tid).await;
                        return Err(RunError::new(
                            Kind::Functions,
                            format!(
                                "The model kept calling functions: still more after {rounds} rounds (Settings › Runner: function call rounds per answer)"
                            ),
                        ));
                    }
                    let results = self
                        .answer_calls(s, mid, start, &calls[answered.len()..], &answered, cfg)
                        .await?;
                    answered.extend(results);
                    rounds += 1;
                    // `respond` returns once the run has gone on (or fails), so from here it's an
                    // ordinary run again: it may also end at once without adding anything.
                    changed_at = self.now();
                    stopped_at = None;
                    self.set_state("running", "Waiting for the answer");
                }
                self.sleep(0.3).await;
                continue;
            }
            if running {
                stopped_at = None;
            } else {
                let stopped = *stopped_at.get_or_insert(t);
                if let Some(e) = &turn_error {
                    let partial = !text.is_empty()
                        && !norm(e).contains(&norm(&text))
                        && !norm(&text).contains(&norm(e));
                    let msg = format!(
                        "{e}{}",
                        if partial {
                            " (the partial answer was discarded)"
                        } else {
                            ""
                        }
                    );
                    return Err(RunError::new(classify(e).unwrap_or(Kind::Unavailable), msg));
                }
                if truthy(get("runTimes")) && !self.run_state().run_times_seen {
                    // The site marks finished turns with their run time.
                    self.run_state().run_times_seen = true;
                    let _ = self.store.kv_set("run_times_seen", &true);
                }
                if !text.is_empty() && t - changed_at >= settle {
                    if let Some(last) = errors.last() {
                        return Err(RunError::new(
                            classify(last).unwrap_or(Kind::Unavailable),
                            format!("{last} (the answer may be cut off, so it was discarded)"),
                        ));
                    }
                    // The Run button says the run ended and the text stopped changing, but the
                    // site may still be drawing it (seen cut off after a sleep): where finished
                    // turns get their run time, wait for it, up to 30 s more.
                    if self.run_state().run_times_seen
                        && !truthy(get("finished"))
                        && t - changed_at < settle + 30.0
                    {
                        self.set_state(
                            "running",
                            &format!("Waiting for {} to finish drawing the answer", p.label()),
                        );
                        self.sleep(0.6).await;
                        continue;
                    }
                    return Ok(Answer {
                        text,
                        plain,
                        hidden,
                        via: get("via").cloned().unwrap_or(Value::Null),
                        sources: get("sources")
                            .filter(|v| truthy(Some(v)))
                            .cloned()
                            .unwrap_or(json!([])),
                        widgets: get("widgets")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default(),
                        images: get("images").and_then(py::py_int).unwrap_or(0),
                        model_turns: get("modelTurns").and_then(py::py_int),
                        calls: answered,
                        nudged,
                        queued_ms: (queued_total * 1000.0) as i64,
                        ..Default::default()
                    });
                }
                if text.is_empty() {
                    if let Some(last) = errors.last() {
                        return Err(error_from(last));
                    }
                    if t - stopped > 6.0 {
                        let chars = get("turnChars").and_then(py::py_int).unwrap_or(0);
                        let thought = get("thoughtChars").and_then(py::py_int).unwrap_or(0);
                        if truthy(get("hasTurn")) && chars > 40.max(thought + 20) {
                            // Retrying would only spend quota on an answer that can't be read either.
                            let saved = self.save_dump(s, mid, start, "unreadable").await;
                            return Err(RunError::new(
                                Kind::Unreadable,
                                format!(
                                    "{} shows an answer, but Jardin couldn't read it. {}",
                                    capitalized(p.label()),
                                    match saved {
                                        Some(path) => format!("The page was saved to {path}; share that file so this can be fixed"),
                                        None => "Run the probe on that tab and share the report so this can be fixed".into(),
                                    }
                                ),
                            ));
                        }
                        if !answered.is_empty() && !nudged {
                            nudged = true;
                            tracing::warn!(
                                "message {mid}: the model stopped after {} function calls without answering; asking it to go on",
                                answered.len()
                            );
                            self.set_state(
                                "running",
                                "The model stopped after its function calls; asking it to answer",
                            );
                            let r = self
                                .cmd(
                                    "startRun",
                                    json!({"text": NUDGE, "files": []}),
                                    60.0,
                                    Some(tid),
                                )
                                .await?;
                            if !truthy(r.get("started")) {
                                let errs: Vec<String> = r
                                    .get("errors")
                                    .and_then(Value::as_array)
                                    .into_iter()
                                    .flatten()
                                    .map(py::py_str)
                                    .collect();
                                let err = if errs.is_empty() {
                                    format!("{} didn't start the run", capitalized(p.label()))
                                } else {
                                    errs.join("; ")
                                };
                                return Err(error_from(&err));
                            }
                            changed_at = self.now();
                            stopped_at = None;
                            self.set_state("running", "Waiting for the answer");
                            self.sleep(0.6).await;
                            continue;
                        }
                        if !answered.is_empty() {
                            let saved = self.save_dump(s, mid, start, "no-answer").await;
                            return Err(RunError::new(
                                Kind::Unavailable,
                                format!(
                                    "The model ended without an answer after its function calls{}",
                                    saved
                                        .map(|p| format!(" (the page was saved to {p})"))
                                        .unwrap_or_default()
                                ),
                            ));
                        }
                        return Err(RunError::new(
                            Kind::Unavailable,
                            "The run ended without an answer (the connection may have dropped)",
                        ));
                    }
                }
            }
            self.sleep(poll_gap(last_text.as_deref().unwrap_or("")))
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_read_here() {
        // An answer saved from the live AI Studio, as a poll brings it.
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/aistudio-functions.json"
        ))
        .unwrap();
        let poll = json!({"pageId": "p1", "running": true, "errors": [], "text": "the extension's reading",
                          "turns": fixture["turns"]});
        let out = read_page(&crate::provider::AiStudio, poll);
        assert_eq!(out["text"], fixture["expected"]["text"]);
        assert_eq!(out["calls"].as_array().unwrap().len(), 2);
        assert_eq!(out["calls"][0]["name"], "add_numbers");
        assert_eq!(out["queued"], false);
        assert!(out.get("turns").is_none());
        assert_eq!(out["pageId"], "p1");
        // Without turns, the extension's own reading stands.
        let plain = json!({"pageId": "p1", "text": "theirs"});
        assert_eq!(read_page(&crate::provider::AiStudio, plain.clone()), plain);
    }

    #[test]
    fn gaps_grow_with_the_answer() {
        assert_eq!(poll_gap(""), 0.6);
        assert_eq!(poll_gap(&"x".repeat(350_000)), 2.0);
        assert_eq!(poll_gap(&"x".repeat(1_000_000)), 4.0);
    }
}
