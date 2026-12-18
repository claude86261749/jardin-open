//! Reading coding agents: agy's log, screen and conversation file, pi's session and live
//! files, as one conversation model.
//!
//! - [`agylog`]: what agy's log says (the conversation, a title, sign-in, errors, every input
//!   agy received).
//! - [`termstate`]: what agy's screen shows (the list's state dot, a question's options). For
//!   display only.
//! - [`convmodel`]: the conversation model the chat view shows, the same for every agent.
//! - [`agyconv`], [`piconv`]: agy's and pi's conversation files read into that model.
//! - [`ConversationReader`], [`AnyConversation`]: one way to follow either.
//!
//! Everything here only reads: agy's conversation file is opened read-only, and nothing in this
//! crate sends input to an agent or writes to its files.

pub mod agyconv;
pub mod agylog;
pub mod convmodel;
pub mod piconv;
mod py;
pub mod termstate;

use std::path::{Path, PathBuf};

pub use convmodel::{Change, Entry, UserInput};

/// Following one conversation file, whatever agent wrote it.
pub trait ConversationReader: Send {
    /// The file followed.
    fn path(&self) -> &Path;
    /// The entries new or changed since the last call, and the ids of those no longer shown.
    fn changes(&mut self) -> Vec<Change>;
    /// One entry with nothing cut (Show all), or None when it isn't there. It reads on in the
    /// file first (pi's), hence `&mut`.
    fn full(&mut self, id: &str) -> Option<Entry>;
    /// The conversation's own title (pi's /name, else its first message); None for agents whose
    /// title comes from elsewhere (agy: its log).
    fn title(&self) -> Option<String>;
    /// Every message a person sent, as the agent's file has it, oldest first.
    fn user_inputs(&mut self) -> Vec<UserInput>;
}

impl ConversationReader for agyconv::Conversation {
    fn path(&self) -> &Path {
        agyconv::Conversation::path(self)
    }
    fn changes(&mut self) -> Vec<Change> {
        agyconv::Conversation::changes(self)
    }
    fn full(&mut self, id: &str) -> Option<Entry> {
        agyconv::Conversation::full(self, id)
    }
    fn title(&self) -> Option<String> {
        None
    }
    fn user_inputs(&mut self) -> Vec<UserInput> {
        agyconv::Conversation::user_inputs(self)
    }
}

impl ConversationReader for piconv::Conversation {
    fn path(&self) -> &Path {
        piconv::Conversation::path(self)
    }
    fn changes(&mut self) -> Vec<Change> {
        piconv::Conversation::changes(self)
    }
    fn full(&mut self, id: &str) -> Option<Entry> {
        piconv::Conversation::full(self, id)
    }
    fn title(&self) -> Option<String> {
        piconv::Conversation::title(self)
    }
    fn user_inputs(&mut self) -> Vec<UserInput> {
        piconv::Conversation::user_inputs(self)
    }
}

/// A conversation of either agent, chosen by its file: pi's are `.jsonl`, agy's `.db`.
// One per session, held for its life: the size of pi's variant doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum AnyConversation {
    Agy(agyconv::Conversation),
    Pi(piconv::Conversation),
}

impl AnyConversation {
    /// Follows the file at `path`; `live` is pi's live file (see [`piconv::LIVE`]), unused for agy.
    pub fn open(path: impl Into<PathBuf>, live: Option<PathBuf>) -> Self {
        let path = path.into();
        if path.extension().is_some_and(|e| e == "jsonl") {
            AnyConversation::Pi(piconv::Conversation::new(path, live))
        } else {
            AnyConversation::Agy(agyconv::Conversation::new(path))
        }
    }

    fn reader(&self) -> &dyn ConversationReader {
        match self {
            AnyConversation::Agy(c) => c,
            AnyConversation::Pi(c) => c,
        }
    }

    fn reader_mut(&mut self) -> &mut dyn ConversationReader {
        match self {
            AnyConversation::Agy(c) => c,
            AnyConversation::Pi(c) => c,
        }
    }
}

impl ConversationReader for AnyConversation {
    fn path(&self) -> &Path {
        self.reader().path()
    }
    fn changes(&mut self) -> Vec<Change> {
        self.reader_mut().changes()
    }
    fn full(&mut self, id: &str) -> Option<Entry> {
        self.reader_mut().full(id)
    }
    fn title(&self) -> Option<String> {
        self.reader().title()
    }
    fn user_inputs(&mut self) -> Vec<UserInput> {
        self.reader_mut().user_inputs()
    }
}
