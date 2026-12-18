//! What one poll of a chat's answer turns reads as: the JSON the chat runner works from (and
//! the Python server's `pages.read()` returned), field for field.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::text::plain_of;

/// One poll's reading of the answer turns.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Reading {
    /// The answer as Markdown (every turn's, in order).
    pub text: String,
    /// The answer's code when it is one code block (structured outputs), else the text.
    pub plain: String,
    /// Where the text was found ("chunks", "markdown", ...; "+"-joined per turn).
    pub via: Option<String>,
    /// An error the site showed.
    #[serde(rename = "turnError")]
    pub turn_error: Option<String>,
    /// The function calls in the turns (AI Studio).
    pub calls: Vec<FunctionCall>,
    /// How much text the turns hold (to tell a growing answer from a stalled one).
    #[serde(rename = "turnChars")]
    pub turn_chars: usize,
    #[serde(rename = "thoughtChars")]
    pub thought_chars: usize,
    /// The model's reasoning, as Markdown.
    pub thoughts: String,
    /// Whether the last turn is done.
    pub finished: bool,
    /// Whether the last turn is still waiting to start.
    #[serde(rename = "queuedTurn")]
    pub queued_turn: bool,
    /// Turns AI Studio hasn't drawn (AI Studio only).
    #[serde(rename = "unrenderedTurns", skip_serializing_if = "Option::is_none")]
    pub unrendered_turns: Option<usize>,
    /// What only the Gemini app has.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub gemini: Option<GeminiExtras>,
}

/// The Gemini app's sources, widgets and images.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GeminiExtras {
    /// The links the answer cites.
    pub sources: Vec<Source>,
    /// The app's own widgets in the answer (a quiz, Canvas, ...).
    pub widgets: Vec<Widget>,
    /// How many images the model made.
    pub images: usize,
    /// Whether the app is still working on the last turn.
    pub busy: bool,
}

/// A function call the model made (AI Studio).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FunctionCall {
    /// Its place among the poll's calls.
    pub index: usize,
    /// The turn it is in.
    pub turn: usize,
    pub name: Option<String>,
    /// The arguments, when they read as a JSON object.
    pub args: Option<Map<String, Value>>,
    /// What the call says otherwise, when the arguments can't be read.
    pub raw: String,
}

/// A link a Gemini answer cites.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    pub url: String,
    pub title: String,
}

/// A Gemini app widget in the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Widget {
    pub title: String,
    /// The "Try again without ..." button's text, if there is one.
    pub retry: Option<String>,
}

/// One turn's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) plain: String,
    pub(crate) via: Option<&'static str>,
}

impl Answer {
    pub(crate) fn new(text: String, via: &'static str) -> Self {
        Self {
            plain: plain_of(&text),
            text,
            via: Some(via),
        }
    }

    pub(crate) fn none() -> Self {
        Self {
            text: String::new(),
            plain: String::new(),
            via: None,
        }
    }
}

impl Reading {
    /// The text, plain and via of the turns' answers (those with text).
    pub(crate) fn from_answers(answers: &[Answer]) -> Self {
        let text = answers
            .iter()
            .map(|a| a.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let plain = match answers {
            [one] => one.plain.clone(),
            _ => answers
                .iter()
                .map(|a| a.plain.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
        };
        let via = answers
            .iter()
            .filter_map(|a| a.via)
            .collect::<Vec<_>>()
            .join("+");
        Self {
            text,
            plain,
            via: (!via.is_empty()).then_some(via),
            ..Self::default()
        }
    }
}
