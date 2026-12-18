//! Reading AI Studio and Gemini answer turns: HTML to Markdown, reasoning, errors, function
//! calls, sources, files.
//!
//! The extension sends each answer turn's HTML (as the page has it, minus `<svg>`, `<style>`,
//! `<script>` and comments) and the server works out the answer as Markdown, the reasoning,
//! errors, function calls, sources, and whether a turn is queued or finished. How a site draws
//! its answers changes often; keeping that knowledge here means a fix is a server update (a
//! restart), never a new extension to sign and install.
//!
//! - [`read`]: one poll's turns, as the JSON the chat runner works from ([`Reading`]).
//! - [`files_in`]: the files an answer wrote (`File: name` and a fenced block).
//! - [`token_usage`]: AI Studio's token count dialog.
//! - [`plain_of`]: the code of an answer that is one code block.
//!
//! This is a port of the Python server's `pages.py`, and its output is the same, field for
//! field: the HTML is read with a tokenizer and tree builder that behave as Python's
//! `html.parser` did ([`html`]), not an HTML5 one, and white space is what Python's `\s` is.

mod aistudio;
mod files;
mod gemini;
mod html;
mod markdown;
mod py;
mod reading;
mod text;
mod tokens;

pub use files::{OutputFile, files_in, safe_name};
pub use reading::{FunctionCall, GeminiExtras, Reading, Source, Widget};
pub use text::plain_of;
pub use tokens::token_usage;

/// Why a page could not be read: so far only HTML nested too deeply to convert (the runner then
/// goes by the extension's own reading, as it did when the Python server hit its recursion
/// limit).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct PageError {
    pub message: String,
}

impl PageError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// The sites whose answers can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    AiStudio,
    Gemini,
}

impl Site {
    /// The site a provider name stands for: "gemini" is the Gemini app, anything else AI Studio.
    pub fn of(provider: &str) -> Self {
        if provider == "gemini" {
            Site::Gemini
        } else {
            Site::AiStudio
        }
    }
}

/// One poll's answer turns (their HTML, oldest first) read, as [`Reading`].
pub fn reading(site: Site, turns_html: &[String]) -> Result<Reading, PageError> {
    match site {
        Site::AiStudio => aistudio::AiStudio::new().read(turns_html),
        Site::Gemini => gemini::Gemini::new().read(turns_html),
    }
}

/// One poll's answer turns read, as JSON: `{"text", "plain", "via", "turnError", "calls",
/// "turnChars", "thoughtChars", "thoughts", "finished", "queuedTurn"}`, with "unrenderedTurns"
/// for AI Studio and "sources", "widgets", "images", "busy" for the Gemini app. `provider` is
/// "aistudio" or "gemini" (anything else reads as AI Studio).
pub fn read(provider: &str, turns_html: &[String]) -> Result<serde_json::Value, PageError> {
    let r = reading(Site::of(provider), turns_html)?;
    serde_json::to_value(r).map_err(|e| PageError::new(e.to_string()))
}
