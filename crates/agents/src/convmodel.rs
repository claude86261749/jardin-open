//! A code session's conversation, whatever agent it runs: the model the chat view shows.
//!
//! Every agent's own conversation file is mapped onto this ([`crate::piconv`] for pi,
//! [`crate::agyconv`] for agy), and the chat view (`ui/codechat.js`) knows only this. It follows
//! pi's session format (pi's `docs/session-format.md`, the published one) closely, flattened to
//! the path being shown and with the tools' calls and results read into the same few fields for
//! every agent.
//!
//! A conversation is a list of [`Entry`]s: an `id` (stable while the conversation lasts; what a
//! change or "gone" refers to), a `seq` (its place: the chat shows entries by seq), when it was
//! (`at`, seconds since the epoch, or null), whether it is still being written (`busy`), how many
//! characters were left out of its long texts (`cut`, [`CUT`] each; `full(id)` has them all),
//! and by `role` ([`Body`]):
//!
//! - `user`: `content` (text and image blocks)
//! - `assistant`: `content` (text, thinking and toolCall blocks, in the order written), `model`,
//!   `provider`, `stopReason` (stop | toolUse | length | error | aborted; null while busy),
//!   `error` (with error or aborted), `usage`
//! - `toolResult`: the call it answers and what the view shows of it ([`ToolResult`])
//! - `compaction`: the agent summarised what came before ([`Compaction`])
//! - `notice`: model | thinking | system | task | custom | unknown, with a title and a text
//! - `error`: the agent reported an error outside a reply
//!
//! A conversation reader follows one file: `changes()` gives the entries that are new or changed
//! since the last call ([`Change::Entry`]), and `{"id": ..., "gone": true}` ([`Change::Gone`]) for
//! one that left the path shown (a rewind, a branch); `full(id)` gives one entry with nothing cut.
//!
//! The JSON these types serialize to is exactly what the old Python server sent (field names,
//! which fields are present, which are null), since the chat view reads it unchanged. Where a
//! field is "present, maybe null" in one case and "absent" in another, it is an
//! `Option<Option<_>>` (or an `Option<Value>`) skipped when the outer option is `None`.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::py;

/// The longest text kept per field in `changes()` (outputs, file contents, thinking).
pub const CUT: usize = 12_000;
/// The longest target line.
pub const TARGET: usize = 160;

// ------------------------------------------------------------ cutting long texts

/// How much of a long text is kept while one entry is made: all of it (Show all), or [`CUT`]
/// characters per field, counting what was left out so the entry can say so (`cut`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Budget {
    /// Nothing is cut (`full(id)`).
    Whole,
    /// Texts are cut to [`CUT`] characters; the number is what was left out so far.
    Cut(usize),
}

impl Budget {
    /// A budget that cuts, with nothing left out yet.
    pub fn cutting() -> Self {
        Budget::Cut(0)
    }

    /// Whether this budget keeps everything.
    pub fn is_whole(&self) -> bool {
        matches!(self, Budget::Whole)
    }

    /// The characters left out so far (0 for [`Budget::Whole`]).
    pub fn left_out(&self) -> usize {
        match self {
            Budget::Whole => 0,
            Budget::Cut(n) => *n,
        }
    }

    /// `text` cut to [`CUT`] characters, adding what was left out to the budget.
    pub fn cut(&mut self, text: &str) -> String {
        self.cut_to(text, CUT)
    }

    /// `text` cut to `limit` characters (counted as Python counts them: code points).
    pub fn cut_to(&mut self, text: &str, limit: usize) -> String {
        match self {
            Budget::Whole => text.to_string(),
            Budget::Cut(left) => match text.char_indices().nth(limit) {
                None => text.to_string(),
                Some((end, _)) => {
                    *left += text[end..].chars().count();
                    text[..end].to_string()
                }
            },
        }
    }

    /// Long argument values (a file's content, an edit) cut like the rest.
    pub fn cut_args(&mut self, args: &Map<String, Value>) -> Map<String, Value> {
        if self.is_whole() {
            return args.clone();
        }
        args.iter()
            .map(|(k, v)| {
                let v = match v {
                    Value::String(s) => Value::String(self.cut(s)),
                    other => other.clone(),
                };
                (k.clone(), v)
            })
            .collect()
    }
}

// ------------------------------------------------------------ small text helpers

/// The first line with something on it, cut to `n` characters (with "…" when cut).
pub fn first_line(text: &str, n: usize) -> String {
    let line = py::splitlines(text)
        .into_iter()
        .find(|x| !py::strip(x).is_empty())
        .unwrap_or("");
    match line.char_indices().nth(n) {
        None => line.to_string(),
        Some((end, _)) => format!("{}…", &line[..end]),
    }
}

/// The text blocks of a content list (or a string), joined with newlines.
pub fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(Value::as_object)
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .map(|b| py::str_or_empty(b.get("text")))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The one line a tool row shows: the command, the file, the pattern.
pub fn target(args: &Map<String, Value>) -> String {
    let s = |k: &str| args.get(k).and_then(Value::as_str);
    for k in ["command", "CommandLine", "cmd"] {
        if let Some(v) = s(k).filter(|v| !py::strip(v).is_empty()) {
            return first_line(v, TARGET);
        }
    }
    for k in [
        "path",
        "file_path",
        "Path",
        "AbsolutePath",
        "TargetFile",
        "file",
    ] {
        if let Some(v) = s(k).filter(|v| !v.is_empty()) {
            return v.to_string();
        }
    }
    for k in [
        "pattern",
        "query",
        "Query",
        "url",
        "Url",
        "SearchPath",
        "title",
    ] {
        if let Some(v) = s(k).filter(|v| !v.is_empty()) {
            return first_line(v, TARGET);
        }
    }
    String::new()
}

// ------------------------------------------------------------ tools

/// A tool call's kind: what the view draws it as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolKind {
    Bash,
    Read,
    Edit,
    Write,
    Search,
    Web,
    Ask,
    Plan,
    Mcp,
    Task,
    Other,
}

/// A tool call as the model has it: `{"type": "toolCall", "id", "name", "tool", "arguments",
/// "target"}`. It is both a content block of a reply and the `call` of a tool's result.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename = "toolCall")]
pub struct ToolCall {
    pub id: Option<String>,
    pub name: String,
    pub tool: ToolKind,
    pub arguments: Map<String, Value>,
    pub target: String,
}

impl ToolCall {
    /// A call from what an agent wrote: arguments that aren't an object become `{"input": ...}`
    /// (nothing at all, `{}`), and the target line is read from them.
    pub fn new(
        id: Option<String>,
        name: impl Into<String>,
        tool: ToolKind,
        args: Option<&Value>,
    ) -> Self {
        let arguments = match args {
            Some(Value::Object(m)) => m.clone(),
            None | Some(Value::Null) => Map::new(),
            Some(Value::String(s)) if s.is_empty() => Map::new(),
            Some(other) => Map::from_iter([("input".to_string(), other.clone())]),
        };
        Self::with_args(id, name, tool, arguments)
    }

    /// A call whose arguments are already an object.
    pub fn with_args(
        id: Option<String>,
        name: impl Into<String>,
        tool: ToolKind,
        arguments: Map<String, Value>,
    ) -> Self {
        let target = target(&arguments);
        Self {
            id,
            name: name.into(),
            tool,
            arguments,
            target,
        }
    }
}

// ------------------------------------------------------------ content blocks

/// `{"type": "text", "text"}`
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename = "text")]
pub struct TextBlock {
    pub text: String,
}

/// `{"type": "thinking", "text", "seconds"?, "redacted"?}`
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename = "thinking")]
pub struct ThinkingBlock {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redacted: Option<bool>,
}

/// `{"type": "image", "mime", "bytes", "data"? (only in full()), "path"?}`
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename = "image")]
pub struct ImageBlock {
    pub mime: String,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// One block of an entry's content.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Block {
    Text(TextBlock),
    Thinking(ThinkingBlock),
    Image(ImageBlock),
    ToolCall(ToolCall),
}

impl Block {
    /// A text block.
    pub fn text(text: impl Into<String>) -> Self {
        Block::Text(TextBlock { text: text.into() })
    }

    /// The block's `type`.
    pub fn kind(&self) -> &'static str {
        match self {
            Block::Text(_) => "text",
            Block::Thinking(_) => "thinking",
            Block::Image(_) => "image",
            Block::ToolCall(_) => "toolCall",
        }
    }
}

// ------------------------------------------------------------ entries

/// One entry of a conversation (see the module's doc for the fields).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub id: String,
    pub seq: i64,
    pub at: Option<f64>,
    pub busy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<usize>,
    #[serde(flatten)]
    pub body: Body,
}

impl Entry {
    /// The entry's role, as the JSON names it.
    pub fn role(&self) -> &'static str {
        match self.body {
            Body::User { .. } => "user",
            Body::Assistant(_) => "assistant",
            Body::ToolResult(_) => "toolResult",
            Body::Compaction(_) => "compaction",
            Body::Notice(_) => "notice",
            Body::Error { .. } => "error",
        }
    }

    /// The entry as JSON.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// What an entry is, by `role`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "role")]
pub enum Body {
    #[serde(rename = "user")]
    User { content: Vec<Block> },
    #[serde(rename = "assistant")]
    Assistant(Box<Assistant>),
    #[serde(rename = "toolResult")]
    ToolResult(Box<ToolResult>),
    #[serde(rename = "compaction")]
    Compaction(Compaction),
    #[serde(rename = "notice")]
    Notice(Notice),
    #[serde(rename = "error")]
    Error { text: String },
}

/// A reply of the model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Assistant {
    pub content: Vec<Block>,
    pub model: Option<String>,
    pub provider: Option<String>,
    #[serde(rename = "stopReason")]
    pub stop_reason: Option<String>,
    pub usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a reply cost, as the agent wrote it (any of them may be null).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Usage {
    pub input: Value,
    pub output: Value,
    #[serde(rename = "cacheRead")]
    pub cache_read: Value,
    #[serde(rename = "cacheWrite")]
    pub cache_write: Value,
    pub cost: Value,
}

/// A tool's result, with what the view shows read out of its call and result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolResult {
    /// The toolCall it answers (null if the agent didn't link it).
    #[serde(rename = "toolCallId")]
    pub tool_call_id: Option<String>,
    #[serde(rename = "toolName")]
    pub tool_name: String,
    pub tool: ToolKind,
    /// The call; for an agent that keeps call and result together (agy), the result's own.
    pub call: ToolCall,
    #[serde(rename = "isError")]
    pub is_error: bool,
    /// What the tool gave the model (text and image blocks).
    pub content: Vec<Block>,
    /// The agent's own word for it ("Ran", "Read", ...).
    pub verb: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Command>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<Edit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub questions: Option<Vec<Question>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

impl ToolResult {
    /// A result with only the fields every result has.
    pub fn new(
        tool_call_id: Option<String>,
        tool_name: impl Into<String>,
        tool: ToolKind,
        call: ToolCall,
        is_error: bool,
        content: Vec<Block>,
        verb: impl Into<String>,
    ) -> Self {
        Self {
            tool_call_id,
            tool_name: tool_name.into(),
            tool,
            call,
            is_error,
            content,
            verb: verb.into(),
            summary: None,
            files: None,
            command: None,
            edits: None,
            diff: None,
            written: None,
            questions: None,
            plan: None,
            details: None,
            error: None,
            truncated: None,
        }
    }
}

/// A shell command a tool ran.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Command {
    pub command: String,
    pub cwd: Option<String>,
    pub exit: Option<i64>,
    pub output: Option<String>,
    pub background: bool,
    /// A background command's title (agy): present, maybe null, only for those.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<Option<String>>,
}

/// A replacement made in a file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Edit {
    pub old: String,
    pub new: String,
}

/// A question the agent asked, its options and the answer given.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Question {
    pub question: Option<String>,
    pub options: Vec<QuestionOption>,
    pub answer: Option<String>,
}

/// One option of a [`Question`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuestionOption {
    pub key: Option<String>,
    pub label: Option<String>,
}

/// The agent summarised what came before.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Compaction {
    /// compaction (the context was compacted) or branch (an abandoned branch, summarised).
    pub kind: CompactionKind,
    /// Markdown.
    pub summary: String,
    /// pi's compactions only: present, maybe null.
    #[serde(rename = "tokensBefore", skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<Value>,
    /// agy's checkpoints only: present, maybe null.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<Option<i64>>,
}

/// What a [`Compaction`] summarised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactionKind {
    Compaction,
    Branch,
}

/// Something the agent noted: a model change, a thinking level, a system message, ...
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notice {
    pub what: NoticeKind,
    pub title: Option<String>,
    pub text: String,
}

/// The kinds of [`Notice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeKind {
    Model,
    Thinking,
    System,
    Task,
    Custom,
    Unknown,
}

// ------------------------------------------------------------ changes

/// What changed in a conversation since the last read: an entry that is new or changed, or
/// `{"id": ..., "gone": true}` for one no longer shown.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Entry(Entry),
    Gone(String),
}

impl Change {
    /// The id of the entry it is about.
    pub fn id(&self) -> &str {
        match self {
            Change::Entry(e) => &e.id,
            Change::Gone(id) => id,
        }
    }

    /// Whether the entry left the conversation shown.
    pub fn is_gone(&self) -> bool {
        matches!(self, Change::Gone(_))
    }

    /// The entry, unless it's gone.
    pub fn entry(&self) -> Option<&Entry> {
        match self {
            Change::Entry(e) => Some(e),
            Change::Gone(_) => None,
        }
    }

    /// The change as JSON.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

impl Serialize for Change {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Change::Entry(e) => e.serialize(s),
            Change::Gone(id) => {
                use serde::ser::SerializeMap;
                let mut m = s.serialize_map(Some(2))?;
                m.serialize_entry("id", id)?;
                m.serialize_entry("gone", &true)?;
                m.end()
            }
        }
    }
}

// ------------------------------------------------------------ what a person typed

/// A message a person sent the agent, as the agent's own conversation file has it: for the check
/// that every input the agent received was sent by a person.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UserInput {
    /// The entry's id in the conversation (agy: the step's number; pi: the entry's id).
    pub id: String,
    /// When, in seconds since the epoch, from the entry's own timestamp (null if it has none).
    pub at: Option<f64>,
    pub text: String,
}
