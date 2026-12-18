//! One try of one answer, and what its failure means.
//!
//! [`Runner::process`] takes a queued answer, runs [`Runner::attempt`] and records the outcome:
//! the answer with what the run measured, or the failure with its kind, which decides the next
//! step ([`Runner::on_failure`]): retry after a backoff, wait without using up a try, wait for a
//! usage limit's reset, or fail.

use std::panic::AssertUnwindSafe;
use std::sync::{Arc, LazyLock};

use base64::Engine;
use futures::FutureExt;
use jardin_core::json::truthy;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::Runner;
use super::answer::{Answer, Start, read_thoughts};
use super::compose::{compose, continued, plan};
use super::outputs::save_outputs;
use super::pool::{SlotRef, lk};
use crate::accounts::active_account;
use crate::extension::{Kind, RunError, RunResult};
use crate::limits::{backoff, classify, parse_reset, try_limit, waiting_delay, when_text};
use crate::provider::capitalized;
use crate::settings::RunnerSettings;
use crate::store::{Message, MessagePatch, Status};
use crate::tasks::panic_text;
use crate::util::py;

/// How long the extension's `startRun` may take before the server gives up on it: the time to
/// clear the box, type and press Run (up to 15 s for Run to be enabled and 20 s for the run to
/// start), plus, with files, the extension's own waits for them (60 s for them to appear and 180
/// s for their uploads, for all files together) and their transfer. Shorter than the extension's
/// own waits, the server would retry while the extension may still press Run.
pub fn start_run_timeout(files: usize) -> f64 {
    const BASE: f64 = 120.0;
    const ATTACH_WAITS: f64 = 60.0 + 180.0;
    const PER_FILE: f64 = 60.0;
    if files == 0 {
        BASE
    } else {
        BASE + ATTACH_WAITS + PER_FILE * files as f64
    }
}

/// A quota limit that names no reset time.
static QUOTA_WITHOUT_RESET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:daily|weekly|usage|plan)\s+limit|reached your (?:daily|weekly|usage)")
        .unwrap()
});

/// What an attempt produced, besides the answer.
pub(crate) struct Outcome {
    pub answer: Answer,
    pub warnings: Vec<String>,
    pub replayed: bool,
    pub sent_chars: usize,
    pub model: Value,
    pub provider: String,
    pub account: Value,
}

fn tokens_between(before: Option<&Value>, after: &Value, fresh: bool) -> Value {
    let n = |v: Option<&Value>, k: &str| v.and_then(|v| v.get(k)).and_then(py::py_int).unwrap_or(0);
    // A new Temporary chat: nothing came before.
    let before = if fresh { None } else { before };
    // The request sent the whole conversation so far plus the new message; it wrote the rest.
    json!({
        "input": n(before, "total") + (n(Some(after), "input") - n(before, "input")).max(0),
        "output": (n(Some(after), "output") - n(before, "output")).max(0),
        "context": n(Some(after), "total"),
        "window": after.get("window").cloned().unwrap_or(Value::Null),
        "source": "aistudio",
    })
}

impl Runner {
    /// Runs one queued answer (one try) and records how it went.
    pub(crate) async fn process(self: &Arc<Self>, msg: Message, cfg: RunnerSettings) {
        let _busy = self.busy.lock().await;
        let mid = msg.id.clone();
        let tries = msg.tries + 1;
        let started = self.now();
        let provider = self
            .store
            .chat(&msg.chat_id)
            .ok()
            .flatten()
            .map(|c| self.providers.of_settings(&c.settings).clone());
        let provider = provider.unwrap_or_else(|| self.providers.default_provider().clone());
        self.run_state().current = Some(mid.clone());
        let m = self.store.message_update(
            &mid,
            MessagePatch::status(Status::Running)
                .tries(tries)
                .next_try_at(None),
        );
        self.ui.message(m.ok().flatten().as_ref());
        self.set_state("running", &format!("Preparing {}", provider.label()));

        let result = AssertUnwindSafe(self.attempt(&msg, &cfg))
            .catch_unwind()
            .await;
        match result {
            Ok(Ok(outcome)) => self.on_success(&msg, outcome, &cfg, started).await,
            Ok(Err(e)) => self.on_failure(&mid, tries, e, &cfg, started).await,
            Err(panic) => {
                // A bug; still never leave the message stuck.
                let text = panic_text(&*panic);
                tracing::error!("attempt crashed: {text}");
                self.on_failure(
                    &mid,
                    tries,
                    RunError::new(Kind::Page, format!("Internal error: {text}")),
                    &cfg,
                    started,
                )
                .await
            }
        }

        {
            let mut r = self.run_state();
            r.current = None;
            r.current_tab = None;
            r.cancel_requested.remove(&mid);
        }
        self.live.clear(&mid);
        self.save_slots();
        self.push_status();
    }

    async fn on_success(
        self: &Arc<Self>,
        msg: &Message,
        o: Outcome,
        cfg: &RunnerSettings,
        started: f64,
    ) {
        let mid = &msg.id;
        let chat = self.store.chat(&msg.chat_id).ok().flatten();
        let settings = chat
            .as_ref()
            .map(|c| c.settings.clone())
            .unwrap_or_default();
        let controls = crate::settings::controls(&settings);
        if let Ok(Some(current)) = self.store.message(mid) {
            let now = self.now();
            let a = &o.answer;
            let mut meta = current.meta.clone();
            let set = |meta: &mut Map<String, Value>, k: &str, v: Value| {
                meta.insert(k.into(), v);
            };
            set(&mut meta, "ms", json!(((now - started) * 1000.0) as i64));
            set(&mut meta, "at", json!(now));
            set(
                &mut meta,
                "model",
                py::or(settings.get("model"), Some(&o.model))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            set(
                &mut meta,
                "thinking",
                py::or(
                    controls.get("select:Thinking Level"),
                    controls.get("select:Thinking level"),
                )
                .cloned()
                .unwrap_or(Value::Null),
            );
            set(&mut meta, "warnings", json!(o.warnings));
            set(&mut meta, "replayed", json!(o.replayed));
            set(&mut meta, "sent_chars", json!(o.sent_chars));
            set(&mut meta, "plain", json!(a.plain));
            set(&mut meta, "hidden", json!(a.hidden));
            set(&mut meta, "thoughts", json!(a.thoughts));
            set(&mut meta, "read_via", a.via.clone());
            set(&mut meta, "calls", Value::Array(a.calls.clone()));
            set(&mut meta, "nudged", json!(a.nudged));
            set(&mut meta, "queued_ms", json!(a.queued_ms));
            set(&mut meta, "provider", json!(o.provider));
            set(&mut meta, "sources", a.sources.clone());
            set(&mut meta, "account", o.account.clone());
            set(&mut meta, "tokens", a.tokens.clone().unwrap_or(Value::Null));
            set(&mut meta, "chars_out", json!(py::char_len(&a.text)));
            if chat.as_ref().is_some_and(|c| c.batch_id.is_none()) {
                let mut files = a.image_files.clone();
                files.extend(save_outputs(&self.store, &a.text, cfg));
                set(&mut meta, "files", json!(files));
            }
            if let Some(w) = &a.widget_retried {
                set(&mut meta, "widget_retried", Value::Array(w.clone()));
            }
            let patch = MessagePatch::status(Status::Done)
                .text(a.text.clone())
                .error(None, None)
                .meta(meta);
            match self.store.message_update(mid, patch) {
                Ok(m) => {
                    let _ = self.store.touch(&msg.chat_id);
                    self.ui.message(m.as_ref());
                }
                Err(e) => tracing::error!("couldn't store the answer {mid}: {e:#}"),
            }
        }
        self.with_health(&o.provider, |h| *h = Default::default());
        if self.limit_until(&o.provider, cfg).is_some() {
            self.set_limit(&o.provider, None, "", cfg);
        }
        let p = self.provider(&o.provider);
        if p.features().usage_page {
            self.refresh_usage_soon(&o.provider);
        }
        let tab = self.run_state().current_tab;
        if let Some(s) = tab.and_then(|t| self.pool.get(t)) {
            self.repair_later(s, mid.clone(), 15.0);
        }
    }

    /// Records a failed try and decides what comes next.
    pub(crate) async fn on_failure(
        self: &Arc<Self>,
        mid: &str,
        tries: i64,
        e: RunError,
        cfg: &RunnerSettings,
        started: f64,
    ) {
        let mut e = e;
        let mut tries = tries;
        let tab = self.run_state().current_tab;
        let slot = tab.and_then(|t| self.pool.get(t));
        if let Some(s) = &slot {
            lk(s).dirty = true;
        }
        let Ok(Some(msg)) = self.store.message(mid) else {
            return;
        }; // deleted meanwhile
        let now = self.now();
        let mut meta = msg.meta.clone();
        let mut attempts: Vec<Value> = meta
            .get("attempts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let skip = attempts.len().saturating_sub(19);
        attempts.drain(..skip);
        attempts.push(json!({"at": now, "kind": e.kind.as_str(), "error": e.message, "ms": ((now - started) * 1000.0) as i64}));
        meta.insert("attempts".into(), Value::Array(attempts));
        tracing::warn!(
            "message {mid} try {tries} failed [{}]: {}",
            e.kind,
            e.message
        );
        let update = |me: &Runner, patch: MessagePatch| {
            let m = me.store.message_update(mid, patch).ok().flatten();
            me.ui.message(m.as_ref());
        };

        if e.kind == Kind::Cancelled {
            // Keep what the model had written when it was stopped, as the sites themselves do.
            let text = self.live.text(mid).unwrap_or_default();
            update(
                self,
                MessagePatch::status(Status::Cancelled)
                    .error(Some("cancelled"), Some("Cancelled"))
                    .meta(meta)
                    .text(text),
            );
            return;
        }

        let chat = self.store.chat(&msg.chat_id).ok().flatten();
        let p = chat
            .as_ref()
            .map(|c| self.providers.of_settings(&c.settings).clone())
            .unwrap_or_else(|| self.providers.default_provider().clone());
        let pid = p.id();
        if e.kind == Kind::RateLimit {
            let mut reset = parse_reset(&e.message, now);
            if reset.is_none() && p.features().usage_page {
                let usage = self.usage(pid, true).await;
                reset = usage
                    .as_ref()
                    .and_then(|u| u.get("limits"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|x| x.get("percent").and_then(Value::as_f64).unwrap_or(0.0) >= 100.0)
                    .filter_map(|x| x.get("resets_at").and_then(Value::as_f64))
                    .reduce(f64::max);
            }
            let now = self.now();
            if reset.is_none() && QUOTA_WITHOUT_RESET.is_match(&e.message) {
                // A quota limit that names no reset time: check again every hour instead of
                // spending tries on it.
                let r = now + 3600.0;
                self.set_limit(pid, Some(r), &e.message, cfg);
                e = RunError::new(
                    Kind::Limit,
                    format!(
                        "{} (no reset time given; trying again {})",
                        e.message,
                        when_text(r, now)
                    ),
                );
            } else if let Some(r) = reset {
                self.set_limit(pid, Some(r), &e.message, cfg);
                e = RunError::new(
                    Kind::Limit,
                    format!("{} (resets {})", e.message, when_text(r, now)),
                );
            }
        }
        if e.kind == Kind::Limit {
            // A usage limit with a known reset: wait for it, without using up tries or holding up
            // the other site's messages.
            let until = self.limit_until(pid, cfg).unwrap_or(self.now() + 600.0);
            if let Some(Value::Array(a)) = meta.get_mut("attempts") {
                if let Some(Value::Object(last)) = a.last_mut() {
                    last.insert("kind".into(), json!("limit"));
                    last.insert("error".into(), json!(e.message));
                }
            }
            update(
                self,
                MessagePatch::status(Status::Retrying)
                    .tries(tries - 1)
                    .error(Some("limit"), Some(&e.message))
                    .next_try_at(Some(until + 20.0))
                    .meta(meta),
            );
            self.push_status();
            return;
        }

        let failures = self.with_health(pid, |h| {
            h.failures_in_row += 1;
            h.failures_in_row
        });
        let delay = if e.kind.waits() {
            tries -= 1; // nothing ran, so this try doesn't count
            waiting_delay(failures)
        } else {
            let d = backoff(tries, &e.kind, cfg, self.random.uniform(0.8, 1.2));
            if failures as i64 >= cfg.reload_after_failures
                && !matches!(
                    e.kind,
                    Kind::Config | Kind::Unreadable | Kind::Functions | Kind::ModelSwitched
                )
            {
                // Reload the tab it failed in before its next run; other tabs are fine.
                if let Some(s) = &slot {
                    lk(s).reload_pending = true;
                }
            }
            d
        };
        let now = self.now();
        let patch = if e.kind.waits() || tries < try_limit(&e.kind, cfg) {
            if e.kind != Kind::Config {
                self.with_health(pid, |h| h.not_before = now + delay);
            }
            MessagePatch::status(Status::Retrying).next_try_at(Some(now + delay))
        } else {
            MessagePatch::status(Status::Failed).next_try_at(None)
        };
        update(
            self,
            patch
                .tries(tries)
                .error(Some(e.kind.as_str()), Some(&e.message))
                .meta(meta),
        );
    }

    /// One try: a tab, the conversation in it, the run settings, the message, the answer.
    pub(crate) async fn attempt(
        self: &Arc<Self>,
        msg: &Message,
        cfg: &RunnerSettings,
    ) -> RunResult<Outcome> {
        let chat = self
            .store
            .chat(&msg.chat_id)
            .map_err(|e| RunError::new(Kind::Page, format!("Internal error: {e:#}")))?
            .ok_or_else(|| RunError::new(Kind::Cancelled, "The chat was deleted"))?;
        let p = self.providers.of_settings(&chat.settings).clone();
        if let Some(lim) = self.active_limits(cfg, None).get(p.id()) {
            let when = lim.get("when").and_then(Value::as_str).unwrap_or("");
            return Err(RunError::new(
                Kind::Limit,
                format!(
                    "{}'s usage limit is reached; it resets {when}",
                    capitalized(p.label())
                ),
            ));
        }
        let s = self.acquire(&chat.id, cfg, &*p).await?;
        let tid = lk(&s).tab_id;
        self.run_state().current_tab = Some(tid);
        self.push_status();
        if lk(&s).reload_pending {
            self.ensure_ready(&s, cfg).await?;
            self.reload(&s, cfg).await?;
            lk(&s).reload_pending = false;
        }
        let st = self.ensure_ready(&s, cfg).await?;
        // Firefox throttles background tabs, so show this one in its window while it runs.
        self.cmd("activate", Value::Null, 5.0, Some(tid)).await?;
        if truthy(st.get("running")) {
            self.set_state(
                "running",
                &format!("Stopping a run left over in {}", p.label()),
            );
            self.cmd("stop", Value::Null, 15.0, Some(tid)).await?;
            lk(&s).dirty = true;
        }

        let all = self
            .store
            .messages(&chat.id)
            .map_err(|e| RunError::new(Kind::Page, format!("Internal error: {e:#}")))?;
        let plan = plan(&all, msg);
        if plan.pending.is_empty() {
            return Err(RunError::new(
                Kind::Config,
                "There is no user message to answer",
            ));
        }
        let cont = {
            let g = lk(&s);
            !plan.history.is_empty()
                && !g.dirty
                && g.chat_id.as_deref() == Some(chat.id.as_str())
                && g.last_msg == plan.last_model
                && st.get("pageId").and_then(Value::as_str) == g.page_id.as_deref()
                && st.get("modelTurns").and_then(py::py_int) == Some(g.model_turns)
        };
        {
            let g = lk(&s);
            tracing::info!(
                "message {} try {}: tab {tid}, {} (tab holds chat {:?}, last {:?}, dirty {}; page turns {}/{}, believed {})",
                msg.id,
                msg.tries + 1,
                if cont {
                    "continuing the chat".to_string()
                } else if plan.history.is_empty() {
                    "new chat".into()
                } else {
                    format!("replaying {} turns", plan.history.len())
                },
                g.chat_id,
                g.last_msg,
                g.dirty,
                st.get("modelTurns").unwrap_or(&serde_json::Value::Null),
                st.get("turns").unwrap_or(&serde_json::Value::Null),
                g.model_turns
            );
        }
        for other in self.pool.all() {
            if !Arc::ptr_eq(&other, &s) && lk(&other).chat_id.as_deref() == Some(chat.id.as_str()) {
                lk(&other).forget_page(); // the chat moves to this tab; the old copy goes stale
            }
        }
        if !cont && (truthy(st.get("turns")) || truthy(st.get("attachments"))) {
            self.set_state("running", "Starting a new Temporary chat");
            self.cmd("newChat", Value::Null, 30.0, Some(tid)).await?;
        }
        if !cont {
            lk(&s).forget_page();
        }
        lk(&s).last_used = self.now();

        self.ensure_temporary(&s, cfg).await?;
        self.set_state("running", "Applying run settings");
        let applied = self.apply_settings(&s, &chat.settings, !cont, cfg).await?;
        let mut warnings = applied.warnings;

        if cont {
            if let Some(last) = &plan.last_model {
                self.repair(&s, last).await; // the previous answer may have been stored cut off
            }
        }
        let (text, file_ids) = if cont {
            continued(&plan.pending)
        } else {
            let preamble = if p.features().system_in_first_message {
                p.preamble(&chat.settings, cfg)
            } else {
                String::new()
            };
            compose(&self.store, &plan, cfg.reattach_files, &preamble)
        };
        let records = self.store.files(&file_ids).unwrap_or_default();
        let gone: Vec<String> = records
            .iter()
            .filter(|f| f.forgotten.is_some_and(|t| t != 0.0) || !self.store.file_exists(&f.id))
            .map(|f| f.name.clone())
            .collect();
        warnings.extend(
            gone.iter()
                .map(|n| format!("Not sent, since it was forgotten: {n}")),
        );
        let mut files = Vec::new();
        for f in records.iter().filter(|f| !gone.contains(&f.name)) {
            let data = self
                .store
                .file_bytes(&f.id)
                .map_err(|e| RunError::new(Kind::Page, format!("Internal error: {e:#}")))?;
            files.push(json!({"name": f.name, "type": f.mime, "b64": base64::engine::general_purpose::STANDARD.encode(data)}));
        }

        // The site's own token count of the conversation, before and after: the run's exact tokens.
        let tokens_before = if p.features().token_count {
            self.read_tokens(&s).await
        } else {
            None
        };
        self.set_state(
            "running",
            if files.is_empty() {
                "Sending the message"
            } else {
                "Uploading files"
            },
        );
        {
            let mut g = lk(&s);
            g.dirty = true; // the page changes from here on
            g.chat_id = Some(chat.id.clone());
        }
        let timeout = start_run_timeout(files.len());
        let start_v = self
            .cmd(
                "startRun",
                json!({"text": text, "files": files, "expect": applied.mode}),
                timeout,
                Some(tid),
            )
            .await?;
        if !truthy(start_v.get("started")) {
            let errs: Vec<String> = start_v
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
            return Err(RunError::new(
                classify(&err).unwrap_or(Kind::Unavailable),
                err,
            ));
        }
        let start = Start::from(&start_v).with_mode(applied.mode.clone());
        let mut answer = self.wait_answer(&s, &msg.id, &start, cfg).await?;
        if p.features().token_count {
            if let Some(after) = self.read_tokens(&s).await {
                answer.tokens = Some(tokens_between(tokens_before.as_ref(), &after, !cont));
            }
        }
        if p.features().widgets {
            answer = self
                .without_widgets(&s, &msg.id, &start, cfg, answer)
                .await?;
        }
        if p.features().generated_images && answer.images > 0 && chat.batch_id.is_none() {
            answer.image_files = self.save_images(&s, &start).await;
        }
        answer.thoughts = match self
            .cmd("thoughts", json!({"before": start.before}), 15.0, Some(tid))
            .await
        {
            Ok(th) => read_thoughts(&*p, &th),
            Err(e) => {
                // The answer is what matters; don't fail over the reasoning.
                tracing::warn!("couldn't read the reasoning: {}", e.message);
                String::new()
            }
        };
        let model = {
            let mut g = lk(&s);
            g.chat_id = Some(chat.id.clone());
            g.last_msg = Some(msg.id.clone());
            g.model_turns = answer
                .model_turns
                .filter(|n| *n != 0)
                .unwrap_or(start.before + 1);
            g.dirty = false;
            g.run_before = start.before;
            g.last_used = self.now();
            g.model.clone()
        };
        Ok(Outcome {
            answer,
            warnings,
            replayed: !cont && !plan.history.is_empty(),
            sent_chars: py::char_len(&text),
            model,
            provider: p.id().to_string(),
            account: active_account(cfg)
                .map(|a| a.to_json())
                .unwrap_or(Value::Null),
        })
    }

    /// The site's token count of the conversation in the tab (None when it can't be read).
    async fn read_tokens(&self, s: &SlotRef) -> Option<Value> {
        let tid = lk(s).tab_id;
        let r = match self.cmd("peek", json!({}), 10.0, Some(tid)).await {
            Ok(r) => r,
            Err(e) => {
                // An extension from before 0.8, or no count on the page.
                tracing::info!("couldn't read the token count: {}", e.message);
                return None;
            }
        };
        let texts: Vec<String> = r.get("texts")?.as_array()?.iter().map(py::py_str).collect();
        std::panic::catch_unwind(|| jardin_pages::token_usage(&texts))
            .ok()
            .flatten()
    }

    /// When the app answered with a widget (despite the house instructions, or with them off),
    /// takes its own offer to answer again without it, once: a widget's content can't be shown.
    async fn without_widgets(
        &self,
        s: &SlotRef,
        mid: &str,
        start: &Start,
        cfg: &RunnerSettings,
        answer: Answer,
    ) -> RunResult<Answer> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let Some(selector) = self.provider(&provider).widget_retry_selector() else {
            return Ok(answer);
        };
        if !answer.widgets.iter().any(|w| truthy(w.get("retry"))) {
            return Ok(answer);
        }
        self.set_state(
            "running",
            "The app answered with a widget; asking for it as text",
        );
        let r = match self
            .cmd(
                "clickInTurn",
                json!({"before": start.before, "selector": selector}),
                10.0,
                Some(tid),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => {
                // An extension from before 0.7 doesn't have this.
                tracing::warn!(
                    "couldn't ask for the answer without its widget: {}",
                    e.message
                );
                return Ok(answer);
            }
        };
        if !truthy(r.get("clicked")) {
            return Ok(answer);
        }
        self.sleep(4.0).await;
        let mut again = self.wait_answer(s, mid, start, cfg).await?;
        again.widget_retried = Some(
            answer
                .widgets
                .iter()
                .map(|w| w.get("title").cloned().unwrap_or(Value::Null))
                .collect(),
        );
        Ok(again)
    }

    // ------------------------------------------------------------ user actions

    /// Cancels an answer: a running one stops at once (keeping what it wrote), a waiting one is
    /// marked cancelled.
    pub async fn cancel(self: &Arc<Self>, mid: &str) -> Option<Message> {
        let msg = self.store.message(mid).ok().flatten()?;
        match msg.status {
            Status::Running => {
                let tab = {
                    let mut r = self.run_state();
                    r.cancel_requested.insert(mid.to_string());
                    if r.current.as_deref() == Some(mid) {
                        r.current_tab
                    } else {
                        None
                    }
                };
                // Stop the site at once, without waiting for the runner's next look at the page.
                if let Some(tab) = tab.filter(|t| self.pool.get(*t).is_some()) {
                    let me = self.clone();
                    self.tasks.spawn(format!("stop tab {tab}"), async move {
                        me.try_stop(tab).await;
                        Ok(())
                    });
                }
                Some(msg)
            }
            Status::Queued | Status::Retrying | Status::Held => {
                let m = self
                    .store
                    .message_update(
                        mid,
                        MessagePatch::status(Status::Cancelled)
                            .error(Some("cancelled"), Some("Cancelled"))
                            .next_try_at(None),
                    )
                    .ok()
                    .flatten();
                self.ui.message(m.as_ref());
                m
            }
            _ => Some(msg),
        }
    }

    /// Runs a failed, cancelled or waiting answer again now.
    pub async fn retry_now(&self, mid: &str) -> Option<Message> {
        let msg = self.store.message(mid).ok().flatten()?;
        if !matches!(
            msg.status,
            Status::Failed | Status::Cancelled | Status::Retrying
        ) {
            return Some(msg);
        }
        let tries = if msg.status == Status::Retrying {
            msg.tries
        } else {
            0
        };
        let m = self
            .store
            .message_update(
                mid,
                MessagePatch::status(Status::Queued)
                    .next_try_at(None)
                    .tries(tries),
            )
            .ok()
            .flatten();
        if let Ok(Some(chat)) = self.store.chat(&msg.chat_id) {
            let pid = self.providers.of_settings(&chat.settings).id();
            self.with_health(pid, |h| h.not_before = 0.0);
        }
        self.ui.message(m.as_ref());
        self.poke();
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_run_outlasts_the_extensions_own_waits() {
        // The extension waits up to 60 + 180 s for files, plus 15 + 20 s for Run.
        assert_eq!(start_run_timeout(0), 120.0);
        for n in 1..5 {
            assert!(
                start_run_timeout(n) > 60.0 + 180.0 + 15.0 + 20.0 + 30.0 * n as f64,
                "{n} files"
            );
        }
    }

    #[test]
    fn tokens_of_one_run() {
        let before = json!({"input": 100, "output": 50, "total": 150});
        let after = json!({"input": 220, "output": 90, "total": 310, "window": 1_048_576});
        assert_eq!(
            tokens_between(Some(&before), &after, false),
            json!({"input": 270, "output": 40, "context": 310, "window": 1_048_576, "source": "aistudio"})
        );
        assert_eq!(tokens_between(Some(&before), &after, true)["input"], 220);
    }
}
