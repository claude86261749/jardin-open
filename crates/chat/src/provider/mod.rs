//! The sites chats run on, each a [`Provider`]: AI Studio and the Gemini app, both driven
//! through the extension.
//!
//! The runner is the same for every site: tabs, replay, retries, limits, the function loop.
//! What differs is here, behind one trait: the site's addresses and accounts, how a chat's
//! settings become the run settings the extension applies, what a poll of its page means, and
//! what the site has that others don't ([`Features`]: a token count, widgets to ask away,
//! generated images, a usage page). A new site is a new implementation and an entry in
//! [`Providers::new`]; nothing in the runner names a site.
//!
//! A chat's `settings.provider` picks its site; AI Studio when unset or unknown.

mod aistudio;
mod gemini;

use std::sync::Arc;

use jardin_core::functions::FunctionHost;
use serde_json::{Map, Value};

pub use aistudio::AiStudio;
pub use gemini::Gemini;

use crate::extension::RunResult;
use crate::settings::RunnerSettings;

/// What a site has beyond the common ground.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    /// No system instructions on the site: they lead a conversation's first message.
    pub system_in_first_message: bool,
    /// The site shows its own token count of the conversation, read before and after a run.
    pub token_count: bool,
    /// The site likes answering with widgets this app can't show; it is asked for text instead.
    pub widgets: bool,
    /// The site generates images, saved with the answer's files.
    pub generated_images: bool,
    /// The site has a usage page with the plan's limits and their resets.
    pub usage_page: bool,
    /// The site may switch the model by itself. Its mode is then applied before every turn,
    /// checked just before the message is sent and on every poll of the answer, and a switch
    /// fails the answer (`Kind::ModelSwitched`).
    pub switches_model: bool,
}

/// A chat's settings as the extension's `apply` takes them, with warnings for the answer.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSettings {
    pub payload: Value,
    pub warnings: Vec<String>,
}

/// One site.
pub trait Provider: Send + Sync + 'static {
    /// The id chats and tabs carry (`aistudio`, `gemini`).
    fn id(&self) -> &'static str;
    /// Its name in a sentence ("AI Studio", "the Gemini app").
    fn label(&self) -> &'static str;
    /// Its name before "tab" or "page" ("AI Studio", "Gemini app").
    fn noun(&self) -> &'static str;
    fn host(&self) -> &'static str;
    /// The site's address in Settings › Runner.
    fn address<'a>(&self, cfg: &'a RunnerSettings) -> &'a str;
    /// How many of its tabs to keep open.
    fn max_tabs(&self, cfg: &RunnerSettings) -> usize;
    fn features(&self) -> Features;

    /// The kv key of the run settings read from the site.
    fn caps_key(&self) -> String {
        format!("capabilities:{}", self.id())
    }
    /// The kv key of the defaults for its new chats.
    fn defaults_key(&self) -> String {
        format!("defaults:{}", self.id())
    }

    /// Whether a tab is on a page a run can use.
    fn on_chat_page(&self, url: Option<&str>) -> bool;
    /// Where a tab should go for a new chat: the account chosen in Settings › Accounts, then
    /// the one in the site's address there; without either, the tab keeps its account.
    fn target_url(&self, tab_url: Option<&str>, cfg: &RunnerSettings) -> String;

    /// A chat's settings as run settings for the site.
    fn run_settings(
        &self,
        settings: &Map<String, Value>,
        cfg: &RunnerSettings,
        functions: &dyn FunctionHost,
    ) -> RunResult<RunSettings>;
    /// What leads a new conversation's first message ("" when the site has system instructions).
    fn preamble(&self, settings: &Map<String, Value>, cfg: &RunnerSettings) -> String;
    /// Adds what a poll means on this site to `out`, from the page as the extension sent it
    /// (`poll`) and as `jardin_pages` read it (`read`).
    fn read_poll(
        &self,
        poll: &Map<String, Value>,
        read: &Map<String, Value>,
        out: &mut Map<String, Value>,
    );

    /// The button under an answer that asks for it again without its widget.
    fn widget_retry_selector(&self) -> Option<&'static str> {
        None
    }
    /// The usage page, for the account chats run on now.
    fn usage_url(&self, _cfg: &RunnerSettings) -> Option<String> {
        None
    }
}

/// "The Gemini app" from "the Gemini app".
pub fn capitalized(label: &str) -> String {
    let mut c = label.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The sites, in the order the UI lists them. The first is the default.
#[derive(Clone)]
pub struct Providers {
    list: Vec<Arc<dyn Provider>>,
}

impl Default for Providers {
    fn default() -> Self {
        Self::new()
    }
}

impl Providers {
    pub fn new() -> Self {
        Self {
            list: vec![Arc::new(AiStudio), Arc::new(Gemini)],
        }
    }

    pub fn all(&self) -> &[Arc<dyn Provider>] {
        &self.list
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.list.iter().map(|p| p.id()).collect()
    }

    pub fn default_provider(&self) -> &Arc<dyn Provider> {
        &self.list[0]
    }

    pub fn find(&self, id: &str) -> Option<&Arc<dyn Provider>> {
        self.list.iter().find(|p| p.id() == id)
    }

    /// The site of this id, else the default.
    pub fn get(&self, id: &str) -> &Arc<dyn Provider> {
        self.find(id).unwrap_or(self.default_provider())
    }

    /// The site a chat runs on.
    pub fn of_settings(&self, settings: &Map<String, Value>) -> &Arc<dyn Provider> {
        self.get(
            settings
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )
    }

    /// The site a tab is on, by its address.
    pub fn of_url(&self, url: Option<&str>) -> &Arc<dyn Provider> {
        let host = crate::accounts::host_of(url);
        self.list
            .iter()
            .find(|p| p.host() == host)
            .unwrap_or(self.default_provider())
    }
}

#[cfg(test)]
mod tests;
