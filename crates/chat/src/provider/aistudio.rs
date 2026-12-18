//! Google AI Studio (`aistudio.google.com`).
//!
//! - Run settings come from its own panel; a chat's are applied in the tab before each run.
//!   Safety filters are always off, whatever a chat or batch says.
//! - The house instructions and skills go into the system instructions.
//! - Function calling needs Google Search and Maps grounding off (AI Studio greys it out
//!   otherwise, and Search grounding is on by default), so they're turned off first.
//! - Its token dialog gives each answer's exact tokens; it shows function calls and queues
//!   requests ("Thinking" with nothing yet), which a poll reports.

use std::sync::LazyLock;

use jardin_core::functions::FunctionHost;
use jardin_core::json::truthy;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::{Features, Provider, RunSettings};
use crate::accounts::{account_of, active_account, new_chat_url, origin_of};
use crate::declarations::{FUNCTION_LABEL, FUNCTION_SWITCH, merge_declarations};
use crate::extension::{Kind, RunError, RunResult};
use crate::settings::{RunnerSettings, controls};
use crate::util::py;
use crate::{house, skills};

pub struct AiStudio;

const GROUNDING: [&str; 2] = [
    "switch:Grounding with Google Search",
    "switch:Grounding with Google Maps",
];

static PROMPTS: LazyLock<Regex> = LazyLock::new(|| Regex::new("/prompts/").unwrap());

impl Provider for AiStudio {
    fn id(&self) -> &'static str {
        "aistudio"
    }
    fn label(&self) -> &'static str {
        "AI Studio"
    }
    fn noun(&self) -> &'static str {
        "AI Studio"
    }
    fn host(&self) -> &'static str {
        "aistudio.google.com"
    }
    fn address<'a>(&self, cfg: &'a RunnerSettings) -> &'a str {
        &cfg.aistudio_url
    }
    fn max_tabs(&self, cfg: &RunnerSettings) -> usize {
        cfg.max_tabs.max(1) as usize
    }
    fn features(&self) -> Features {
        Features {
            token_count: true,
            ..Default::default()
        }
    }
    // The first site's keys have no suffix: that is how the data folder has them.
    fn caps_key(&self) -> String {
        "capabilities".into()
    }
    fn defaults_key(&self) -> String {
        "defaults".into()
    }

    fn on_chat_page(&self, url: Option<&str>) -> bool {
        PROMPTS.is_match(url.unwrap_or(""))
    }

    fn target_url(&self, tab_url: Option<&str>, cfg: &RunnerSettings) -> String {
        if let Some(a) = active_account(cfg) {
            let origin = origin_of(&cfg.aistudio_url)
                .unwrap_or_else(|| "https://aistudio.google.com".into());
            return format!("{origin}/u/{}/prompts/new_chat", a.n);
        }
        if account_of(Some(&cfg.aistudio_url)).is_some() {
            return new_chat_url(Some(&cfg.aistudio_url), &cfg.aistudio_url);
        }
        new_chat_url(tab_url, &cfg.aistudio_url)
    }

    fn run_settings(
        &self,
        settings: &Map<String, Value>,
        cfg: &RunnerSettings,
        functions: &dyn FunctionHost,
    ) -> RunResult<RunSettings> {
        let chat_controls = controls(settings);
        let structured = truthy(chat_controls.get("switch:Structured outputs"));
        let extra: Vec<String> = [
            house::instructions(self.features().widgets, cfg, structured),
            skills::instructions(settings.get("skills")),
        ]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect();
        let mut system = settings.get("system").cloned().unwrap_or(Value::Null);
        if !extra.is_empty() {
            let own = system.as_str().unwrap_or("").trim().to_string();
            system = Value::String(
                format!("{own}\n\n{}", extra.join("\n\n"))
                    .trim()
                    .to_string(),
            );
        }
        // Safety filters are always Off, whatever a chat or batch says.
        let mut ctl: Map<String, Value> = chat_controls
            .into_iter()
            .filter(|(k, _)| !k.starts_with("safety:"))
            .collect();
        let mut texts = settings
            .get("texts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut grounding_off = Vec::new();
        if truthy(ctl.get(FUNCTION_SWITCH)) {
            // AI Studio greys out Function calling while grounding is on (Dec 2026), and Search
            // grounding is on by default: turn it off first, before anything else.
            let mut first = Map::new();
            for k in GROUNDING {
                if truthy(ctl.get(k)) {
                    grounding_off.push(k.split_once(':').map_or(k, |(_, l)| l).to_string());
                }
                first.insert(k.into(), Value::Bool(false));
            }
            for (k, v) in ctl {
                if !first.contains_key(&k) {
                    first.insert(k, v);
                }
            }
            ctl = first;
        }
        let mut warnings = declare_functions(settings, &ctl, &mut texts, functions)?;
        warnings.extend(grounding_off.iter().map(|g| {
            format!("{g} was turned off: AI Studio doesn't allow it together with function calling")
        }));
        let payload = json!({
            "model": settings.get("model").cloned().unwrap_or(Value::Null),
            "system": system,
            "controls": ctl,
            "texts": texts,
            "safetyOff": true,
        });
        Ok(RunSettings { payload, warnings })
    }

    fn preamble(&self, _settings: &Map<String, Value>, _cfg: &RunnerSettings) -> String {
        String::new()
    }

    fn read_poll(
        &self,
        poll: &Map<String, Value>,
        read: &Map<String, Value>,
        out: &mut Map<String, Value>,
    ) {
        // The extension finds the boxes to answer calls in by the same order.
        out.insert(
            "calls".into(),
            read.get("calls").cloned().unwrap_or(Value::Array(vec![])),
        );
        let queued = truthy(poll.get("running"))
            && truthy(read.get("queuedTurn"))
            && !truthy(poll.get("errors"));
        out.insert("queued".into(), Value::Bool(queued));
    }
}

/// With Function calling on and server functions selected, declares them (plus any
/// declarations typed into the chat's settings) in the declarations box.
fn declare_functions(
    settings: &Map<String, Value>,
    controls: &Map<String, Value>,
    texts: &mut Map<String, Value>,
    functions: &dyn FunctionHost,
) -> RunResult<Vec<String>> {
    let names: Vec<String> = settings
        .get("functions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(py::py_str)
        .collect();
    if names.is_empty() || !truthy(controls.get(FUNCTION_SWITCH)) {
        return Ok(vec![]);
    }
    let (own, missing) = functions.declarations(&names);
    let warnings = missing
        .iter()
        .map(|n| format!("The server function {n} doesn't exist any more"))
        .collect();
    let merged = merge_declarations(own, texts.get(FUNCTION_LABEL)).map_err(|e| {
        RunError::new(
            Kind::Config,
            format!("The extra function declarations aren't valid: {e}"),
        )
    })?;
    if !merged.is_empty() {
        texts.insert(
            FUNCTION_LABEL.into(),
            Value::String(py::dumps_indent(&Value::Array(merged))),
        );
    }
    Ok(warnings)
}
