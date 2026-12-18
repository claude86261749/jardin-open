//! The function loop: the model's calls are read from the page, run here (through
//! `jardin_core::functions::FunctionHost`), and their results typed into the site as the
//! function response, until the model answers.
//!
//! Only what the model asked for runs: each call is one the page shows, by name and arguments
//! as read from it, and a call whose name or arguments can't be read is refused rather than
//! guessed. The functions a chat may use were declared from its own settings.

use std::time::Duration;

use serde_json::{Value, json};

use super::Runner;
use super::answer::Start;
use super::pool::{SlotRef, lk};
use crate::extension::{Kind, RunError, RunResult};
use crate::limits::classify;
use crate::provider::capitalized;
use crate::settings::RunnerSettings;
use crate::util::py;

impl Runner {
    /// Runs the model's new calls and sends their results to the site. Returns what was answered.
    pub(crate) async fn answer_calls(
        &self,
        s: &SlotRef,
        mid: &str,
        start: &Start,
        calls: &[Value],
        earlier: &[Value],
        cfg: &RunnerSettings,
    ) -> RunResult<Vec<Value>> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let p = self.provider(&provider);
        let chat_id = self
            .store
            .message(mid)
            .ok()
            .flatten()
            .map(|m| m.chat_id)
            .unwrap_or_default();
        let mut results = Vec::with_capacity(calls.len());
        for c in calls {
            if self.cancel_requested(mid) {
                return Err(RunError::new(Kind::Cancelled, "Cancelled"));
            }
            let name = c
                .get("name")
                .filter(|n| jardin_core::json::truthy(Some(n)))
                .map(py::py_str);
            let args = c.get("args").cloned().unwrap_or(Value::Null);
            let Some(name) =
                name.filter(|_| !(args.is_null() && jardin_core::json::truthy(c.get("raw"))))
            else {
                let what = if c
                    .get("name")
                    .is_some_and(|n| jardin_core::json::truthy(Some(n)))
                {
                    "its arguments"
                } else {
                    "which function it calls"
                };
                return Err(RunError::new(
                    Kind::Unreadable,
                    format!(
                        "{} shows a function call, but Jardin couldn't read {what}. Run the probe on that tab and share the report so this can be fixed",
                        capitalized(p.label())
                    ),
                ));
            };
            self.set_state("running", &format!("Running the function {name}"));
            let timeout = Duration::from_secs(cfg.function_timeout.max(1) as u64);
            let r = self
                .functions
                .call(&name, args.clone(), timeout, &chat_id)
                .await;
            tracing::info!(
                "function call {name}({}) -> {}",
                py::take_chars(&args.to_string(), 200),
                py::take_chars(
                    &r.get("response").map(|v| v.to_string()).unwrap_or_default(),
                    200
                )
            );
            results.push(r);
        }
        let mut all = earlier.to_vec();
        all.extend(results.iter().cloned());
        self.live.set_calls(mid, all.clone());
        self.ui
            .partial(mid, &self.live.text(mid).unwrap_or_default(), &all);
        self.set_state(
            "running",
            &format!("Sending the function results to {}", p.label()),
        );
        let responses: Vec<Value> = calls
            .iter()
            .zip(&results)
            .map(|(c, r)| json!({"index": c.get("index").cloned().unwrap_or(Value::Null), "text": py::dumps(r.get("response").unwrap_or(&Value::Null))}))
            .collect();
        let r = self
            .cmd(
                "respond",
                json!({"before": start.before, "responses": responses}),
                60.0,
                Some(tid),
            )
            .await?;
        if !jardin_core::json::truthy(r.get("started")) {
            let errs: Vec<String> = r
                .get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(py::py_str)
                .collect();
            let err = if errs.is_empty() {
                format!(
                    "{} didn't continue after the function response",
                    capitalized(p.label())
                )
            } else {
                errs.join("; ")
            };
            return Err(RunError::new(classify(&err).unwrap_or(Kind::Page), err));
        }
        Ok(results)
    }
}
