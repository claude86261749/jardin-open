//! The runner's view of the Firefox extension, and how a run fails.
//!
//! The runner drives the sites only through [`Extension`]: one command at a time, in a tab, with
//! a timeout. [`jardin_bridge::Bridge`] is the real one; tests put a scripted page behind it.
//! Every failure is a [`RunError`] whose [`Kind`] decides what happens next (retry with backoff,
//! wait without using up tries, wait for a usage limit, or fail at once).

use std::fmt;

use jardin_bridge::{Bridge, BridgeError};
use serde_json::Value;

/// The commands the runner sends (`poll`, `startRun`, `apply`, ...), as the extension takes them.
#[async_trait::async_trait]
pub trait Extension: Send + Sync + 'static {
    fn connected(&self) -> bool;

    /// Runs `action` in the extension (in `tab`, if given) and returns its result.
    async fn command(
        &self,
        action: &str,
        args: Value,
        tab: Option<i64>,
        timeout: f64,
    ) -> Result<Value, BridgeError>;

    /// A message the extension doesn't answer (the selector overrides).
    fn push(&self, msg: Value);

    /// The commands waiting for an answer, for diagnostics.
    fn pending(&self) -> Vec<Value>;
}

#[async_trait::async_trait]
impl Extension for Bridge {
    fn connected(&self) -> bool {
        Bridge::connected(self)
    }
    async fn command(
        &self,
        action: &str,
        args: Value,
        tab: Option<i64>,
        timeout: f64,
    ) -> Result<Value, BridgeError> {
        Bridge::command(self, action, args, tab, timeout).await
    }
    fn push(&self, msg: Value) {
        Bridge::push(self, msg)
    }
    fn pending(&self) -> Vec<Value> {
        self.pending_info()
    }
}

/// What went wrong, which decides what the runner does about it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Kind {
    /// No tab yet, or it is closed, signed out or loading: waits without using up tries.
    Tab,
    /// The extension isn't connected: waits without using up tries.
    Offline,
    Network,
    Page,
    /// A setting the site refuses: retrying can't help.
    Config,
    Busy,
    Cancelled,
    /// A usage limit with a reset time: waits for it.
    Limit,
    RateLimit,
    Blocked,
    Unavailable,
    Timeout,
    /// An answer is on the page but can't be read: retrying would only spend quota.
    Unreadable,
    /// The model kept calling functions.
    Functions,
    /// The site switched to another model than the one picked, by itself: the answer wouldn't
    /// be from the model asked for, so it is discarded and not retried.
    ModelSwitched,
    Other(String),
}

impl Kind {
    pub fn parse(s: &str) -> Self {
        match s {
            "tab" => Self::Tab,
            "offline" => Self::Offline,
            "network" => Self::Network,
            "page" => Self::Page,
            "config" => Self::Config,
            "busy" => Self::Busy,
            "cancelled" => Self::Cancelled,
            "limit" => Self::Limit,
            "rate_limit" => Self::RateLimit,
            "blocked" => Self::Blocked,
            "unavailable" => Self::Unavailable,
            "timeout" => Self::Timeout,
            "unreadable" => Self::Unreadable,
            "functions" => Self::Functions,
            "model_switched" => Self::ModelSwitched,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Tab => "tab",
            Self::Offline => "offline",
            Self::Network => "network",
            Self::Page => "page",
            Self::Config => "config",
            Self::Busy => "busy",
            Self::Cancelled => "cancelled",
            Self::Limit => "limit",
            Self::RateLimit => "rate_limit",
            Self::Blocked => "blocked",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Unreadable => "unreadable",
            Self::Functions => "functions",
            Self::ModelSwitched => "model_switched",
            Self::Other(s) => s,
        }
    }

    /// "Nothing to run on yet": the try doesn't count.
    pub fn waits(&self) -> bool {
        matches!(self, Self::Tab | Self::Offline)
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failed step of a run, with the text the UI shows.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct RunError {
    pub kind: Kind,
    pub message: String,
}

impl RunError {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl From<BridgeError> for RunError {
    fn from(e: BridgeError) -> Self {
        Self::new(Kind::parse(&e.kind), e.message)
    }
}

pub type RunResult<T> = Result<T, RunError>;
