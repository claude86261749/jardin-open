//! The records the store keeps, as the API answers them.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Model,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Model => "model",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Self::User),
            "model" => Some(Self::Model),
            _ => None,
        }
    }
}

/// Where a message is. Your own messages are `sent`; an answer goes `queued` → `running` →
/// `done`, or `retrying` (waiting for its next try) and in the end `failed`, or `cancelled`.
/// `held` is a batch answer waiting for its batch to be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Sent,
    Queued,
    Running,
    Retrying,
    Done,
    Failed,
    Cancelled,
    Held,
}

impl Status {
    pub const ALL: [Status; 8] = [
        Self::Sent,
        Self::Queued,
        Self::Running,
        Self::Retrying,
        Self::Done,
        Self::Failed,
        Self::Cancelled,
        Self::Held,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Retrying => "retrying",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Held => "held",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.as_str() == s)
    }

    /// Still to run, or running.
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Retrying)
    }

    /// Active, or held for its batch.
    pub fn pending(self) -> bool {
        self.active() || self == Self::Held
    }
}

/// A chat. `settings` is the chat's run settings, as the UI made them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub created: f64,
    pub updated: f64,
    pub settings: Map<String, Value>,
    pub batch_id: Option<String>,
    pub batch_conv: Option<String>,
    pub priority: i64,
}

/// A chat as the sidebar shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatSummary {
    pub id: String,
    pub title: String,
    pub created: f64,
    pub updated: f64,
    pub batch_id: Option<String>,
    pub batch_conv: Option<String>,
    pub priority: i64,
    pub count: i64,
    pub last_status: Option<String>,
    pub provider: String,
    pub model: Value,
    /// running, retrying, queued or held when any answer is, else the last answer's status, else
    /// `empty`.
    pub state: String,
}

/// One message. `meta` holds what a run recorded (time, model, warnings, tries, calls, files,
/// tokens, ...), an open object that grew over the versions.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Message {
    pub id: String,
    pub chat_id: String,
    pub seq: i64,
    pub role: Role,
    pub text: String,
    pub attachments: Vec<String>,
    pub status: Status,
    pub error: Option<String>,
    pub error_kind: Option<String>,
    pub tries: i64,
    pub next_try_at: Option<f64>,
    pub meta: Map<String, Value>,
    pub created: f64,
    pub updated: f64,
}

impl Message {
    /// The output files an answer wrote (`meta.files`).
    pub fn output_files(&self) -> Vec<String> {
        ids(self.meta.get("files"))
    }
}

/// A list of ids in stored JSON.
pub fn ids(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A stored file. Its bytes are `files/<id>` in the data folder (the id is the start of their
/// SHA-256), unless it was forgotten.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileRec {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub mime: String,
    pub size: i64,
    pub created: f64,
    /// upload, output (an answer wrote it), batch or tool.
    pub origin: String,
    pub used: Option<f64>,
    pub forgotten: Option<f64>,
}

/// A file as the API shows it (`forgotten` as true or false).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PublicFile {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub mime: String,
    pub size: i64,
    pub origin: String,
    pub created: f64,
    pub used: Option<f64>,
    pub forgotten: bool,
}

impl From<&FileRec> for PublicFile {
    fn from(f: &FileRec) -> Self {
        Self {
            id: f.id.clone(),
            name: f.name.clone(),
            mime: f.mime.clone(),
            size: f.size,
            origin: f.origin.clone(),
            created: f.created,
            used: f.used,
            forgotten: f.forgotten.is_some_and(|t| t != 0.0),
        }
    }
}

/// What [`super::ChatStore::file_add`] answers: the file as it was given.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AddedFile {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub mime: String,
    pub size: i64,
    pub origin: String,
}

/// An imported batch. Its sealed archive is `batches/<id>.enc` in the data folder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Batch {
    pub id: String,
    pub name: String,
    pub title: String,
    pub created: f64,
    pub manifest: Value,
    pub warnings: Vec<String>,
    pub settings: Map<String, Value>,
}

/// Changes to a message; only what is `Some` changes (`Some(None)` empties a column).
#[derive(Debug, Clone, Default)]
pub struct MessagePatch {
    pub status: Option<Status>,
    pub text: Option<String>,
    pub attachments: Option<Vec<String>>,
    pub error: Option<Option<String>>,
    pub error_kind: Option<Option<String>>,
    pub tries: Option<i64>,
    pub next_try_at: Option<Option<f64>>,
    pub meta: Option<Map<String, Value>>,
}

impl MessagePatch {
    pub fn status(status: Status) -> Self {
        Self {
            status: Some(status),
            ..Default::default()
        }
    }
    pub fn tries(mut self, n: i64) -> Self {
        self.tries = Some(n);
        self
    }
    pub fn text(mut self, t: impl Into<String>) -> Self {
        self.text = Some(t.into());
        self
    }
    pub fn error(mut self, kind: Option<&str>, error: Option<&str>) -> Self {
        self.error_kind = Some(kind.map(str::to_string));
        self.error = Some(error.map(str::to_string));
        self
    }
    pub fn next_try_at(mut self, t: Option<f64>) -> Self {
        self.next_try_at = Some(t);
        self
    }
    pub fn meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

/// A model message the runner may take now, with the site its chat runs on.
#[derive(Debug, Clone)]
pub struct Runnable {
    pub message: Message,
    /// The chat's `settings.provider`, as stored.
    pub provider: Option<String>,
}

/// One answer, for the usage statistics.
#[derive(Debug, Clone)]
pub struct StatRow {
    pub status: Status,
    pub meta: Map<String, Value>,
    pub updated: f64,
    pub tries: i64,
    pub text_len: i64,
    pub settings: Map<String, Value>,
    pub batch: bool,
}
