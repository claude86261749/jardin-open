//! The Gemini app (`gemini.google.com`).
//!
//! - Its settings are a mode (the model) and a thinking level. It has no system instructions,
//!   so a conversation's instructions (the house ones, skills, the chat's own) lead its first
//!   message; no tools, function calling or safety settings.
//! - It likes answering with widgets (quizzes, Canvas, charts, ...): it is asked for text, and
//!   one that still comes is retried with its own "Try again without ..." under it.
//! - Images it makes are saved with the answer's files.
//! - Its usage page has the plan's current and weekly use with their reset times.
//! - A temporary conversation stays at `/app`; `/app/<id>` is a saved chat, never used.

use std::sync::LazyLock;

use jardin_core::functions::FunctionHost;
use jardin_core::json::truthy;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::{Features, Provider, RunSettings};
use crate::accounts::{account_of, active_account, host_of};
use crate::extension::RunResult;
use crate::settings::{RunnerSettings, controls};
use crate::{house, skills};

pub struct Gemini;

static CHAT_PAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://gemini\.google\.com(?:/u/\d+)?/app/?(?:[?#].*)?$").unwrap()
});
static APP_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/app/?$").unwrap());

impl Provider for Gemini {
    fn id(&self) -> &'static str {
        "gemini"
    }
    fn label(&self) -> &'static str {
        "the Gemini app"
    }
    fn noun(&self) -> &'static str {
        "Gemini app"
    }
    fn host(&self) -> &'static str {
        "gemini.google.com"
    }
    fn address<'a>(&self, cfg: &'a RunnerSettings) -> &'a str {
        &cfg.gemini_url
    }
    fn max_tabs(&self, cfg: &RunnerSettings) -> usize {
        cfg.gemini_max_tabs.max(1) as usize
    }
    fn features(&self) -> Features {
        Features {
            system_in_first_message: true,
            widgets: true,
            generated_images: true,
            usage_page: true,
            switches_model: true,
            ..Default::default()
        }
    }

    fn on_chat_page(&self, url: Option<&str>) -> bool {
        CHAT_PAGE.is_match(url.unwrap_or(""))
    }

    fn target_url(&self, tab_url: Option<&str>, cfg: &RunnerSettings) -> String {
        let account = active_account(cfg)
            .map(|a| a.part())
            .or_else(|| account_of(Some(&cfg.gemini_url)))
            .or_else(|| {
                if host_of(tab_url) == self.host() {
                    account_of(tab_url)
                } else {
                    None
                }
            })
            .unwrap_or_default();
        format!("https://gemini.google.com{account}/app")
    }

    fn run_settings(
        &self,
        settings: &Map<String, Value>,
        _cfg: &RunnerSettings,
        _functions: &dyn FunctionHost,
    ) -> RunResult<RunSettings> {
        // A mode (model) and a thinking level; the instructions go into the first message.
        let thinking: Map<String, Value> = controls(settings)
            .into_iter()
            .filter(|(k, _)| k == "select:Thinking level")
            .collect();
        let payload = json!({
            "model": settings.get("model").cloned().unwrap_or(Value::Null),
            "texts": {},
            "controls": thinking,
        });
        Ok(RunSettings {
            payload,
            warnings: vec![],
        })
    }

    fn preamble(&self, settings: &Map<String, Value>, cfg: &RunnerSettings) -> String {
        let own = settings
            .get("system")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        [
            house::instructions(self.features().widgets, cfg, false),
            skills::instructions(settings.get("skills")),
            own,
        ]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
    }

    fn read_poll(
        &self,
        poll: &Map<String, Value>,
        read: &Map<String, Value>,
        out: &mut Map<String, Value>,
    ) {
        let widgets = read
            .get("widgets")
            .filter(|v| truthy(Some(v)))
            .cloned()
            .unwrap_or(Value::Array(vec![]));
        let images = read
            .get("images")
            .filter(|v| truthy(Some(v)))
            .cloned()
            .unwrap_or(Value::from(0));
        out.insert("widgets".into(), widgets);
        out.insert("images".into(), images);
        // A turn is still being made until it has its action bar (an image being drawn shows no
        // text and no stop button for a while), unless it shows an error.
        let has_turns = truthy(poll.get("turns"));
        if has_turns
            && !truthy(read.get("turnError"))
            && (truthy(read.get("busy")) || !truthy(read.get("finished")))
        {
            out.insert("running".into(), Value::Bool(true));
        }
    }

    fn widget_retry_selector(&self) -> Option<&'static str> {
        // "Try again without interactive quiz" (and the like) under a widget.
        Some("[data-test-id=retry-without-tool-button] button")
    }

    fn usage_url(&self, cfg: &RunnerSettings) -> Option<String> {
        Some(
            APP_END
                .replace(&self.target_url(None, cfg), "/usage")
                .into_owned(),
        )
    }
}
