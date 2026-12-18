//! Human-only input to coding agents.
//!
//! The promise: **everything a coding agent (agy, pi) receives through its terminal is the
//! direct result of something a person did in this app's UI**: a key they pressed, text they
//! pasted, a message they sent, an option they clicked. Nothing in the server types into an
//! agent on its own: no timer, no retry, no other agent, no tool. This crate makes that a
//! property of the types and checks it afterwards:
//!
//! 1. **[`HumanInput`] is the only thing an agent's terminal accepts.** It can't be built outside
//!    this crate, cloned, or read from JSON. The only way to make one is
//!    [`IntentMinter::mint`], and only one minter exists per process
//!    ([`IntentMinter::take`] gives it out once). The server hands it to its UI WebSocket
//!    handler, which mints one input per frame a signed-in browser sends, and to nothing else.
//!    There is no variant for "the server decided": such an input can't be expressed.
//! 2. **Every write is recorded.** [`Ledger`] appends one line per input to the session's
//!    `inputs.jsonl`: when, what kind, how many bytes, their SHA-256, which UI connection, and a
//!    short preview of a message (never of keystrokes, which may be a password). Each line
//!    carries the hash of the one before, so a line changed or removed afterwards shows.
//! 3. **What the agent received is checked against it.** The agents record their own inputs
//!    (agy's log, pi's session file). [`reconcile`] lists every input an agent received with no
//!    person's input before it: something else typed into the agent, which the UI shows as a
//!    warning.
//!
//! What this can't promise: that the person at the browser isn't a script of their own.

mod ledger;
mod reconcile;

use std::sync::atomic::{AtomicBool, Ordering};

pub use ledger::{Ledger, LedgerEntry, read as ledger_read};
pub use reconcile::{Received, reconcile};

/// What kind of input a person made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputClass {
    /// Keys pressed in the terminal (xterm.js `onData`), as they are.
    Keys,
    /// Text pasted into the terminal (a bracketed paste from xterm.js).
    Paste,
    /// A message sent from the chat view: pasted into the agent's prompt, then Enter.
    Message,
    /// An option clicked in the chat view: arrow keys to it, then Enter.
    Choice,
    /// The terminal emulator answering the agent's own question about the terminal (its
    /// type, the cursor position, focus): xterm.js does this in the person's browser, as
    /// every terminal does. Recorded apart so it's never mistaken for typing.
    Reply,
}

/// One input a person made in the UI, for one session. The only thing an agent's terminal
/// accepts. Deliberately not `Clone`, not `Deserialize`, and without a public constructor.
#[derive(Debug)]
pub struct HumanInput {
    session: String,
    class: InputClass,
    data: Vec<u8>,
    client: String,
    at: f64,
}

impl HumanInput {
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn class(&self) -> InputClass {
        self.class
    }
    /// For keys, pastes and replies, the bytes as the terminal sent them. For a message, its
    /// text; for a choice, the option's label. The session turns those into keys itself.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.data).into_owned()
    }
    pub fn client(&self) -> &str {
        &self.client
    }
    pub fn at(&self) -> f64 {
        self.at
    }
}

static TAKEN: AtomicBool = AtomicBool::new(false);

/// The capability to make [`HumanInput`]s. One per process.
#[derive(Debug)]
pub struct IntentMinter {
    _private: (),
}

impl IntentMinter {
    /// The process's minter. Some the first time, None after. The server takes it at startup
    /// and gives it to the UI WebSocket handler only.
    pub fn take() -> Option<IntentMinter> {
        if TAKEN.swap(true, Ordering::SeqCst) {
            None
        } else {
            Some(IntentMinter { _private: () })
        }
    }

    /// One person's input from one UI frame. `client` names the UI connection it came from.
    pub fn mint(
        &self,
        session: &str,
        class: InputClass,
        data: Vec<u8>,
        client: &str,
    ) -> HumanInput {
        HumanInput {
            session: session.to_string(),
            class,
            data,
            client: client.to_string(),
            at: jardin_core::time::now(),
        }
    }

    /// Sorts what a terminal sent into keys, a paste, or the emulator's reply to a question
    /// the agent asked about the terminal.
    pub fn classify(data: &[u8]) -> InputClass {
        if data.windows(6).any(|w| w == b"\x1b[200~") {
            InputClass::Paste
        } else if is_terminal_reply(data) {
            InputClass::Reply
        } else {
            InputClass::Keys
        }
    }
}

/// The answers a terminal emulator gives on its own: device attributes (`ESC [ ? … c`,
/// `ESC [ > … c`), a cursor position report (`ESC [ row ; col R`), focus in and out (`ESC [ I`,
/// `ESC [ O`), and color reports (`ESC ] 10/11 ; rgb:… BEL|ST`).
fn is_terminal_reply(d: &[u8]) -> bool {
    if d.len() < 3 || d[0] != 0x1b {
        return false;
    }
    match d[1] {
        b'[' => {
            let body = &d[2..d.len() - 1];
            let last = d[d.len() - 1];
            match last {
                b'c' => {
                    matches!(body.first(), Some(b'?' | b'>'))
                        && body[1..].iter().all(|b| b.is_ascii_digit() || *b == b';')
                }
                b'R' => !body.is_empty() && body.iter().all(|b| b.is_ascii_digit() || *b == b';'),
                b'I' | b'O' => body.is_empty(),
                _ => false,
            }
        }
        b']' => {
            let s = &d[2..];
            (s.starts_with(b"10;") || s.starts_with(b"11;") || s.starts_with(b"4;"))
                && (s.ends_with(b"\x07") || s.ends_with(b"\x1b\\"))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_minter_per_process() {
        // The only test that takes it, so the order of tests doesn't matter.
        let m = IntentMinter::take().expect("the first take gives the minter");
        assert!(
            IntentMinter::take().is_none(),
            "a second take gives nothing"
        );
        let i = m.mint("abcd1234", InputClass::Message, b"hello".to_vec(), "ui-1");
        assert_eq!(
            (i.session(), i.class(), i.text().as_str(), i.client()),
            ("abcd1234", InputClass::Message, "hello", "ui-1")
        );
    }

    #[test]
    fn classifies_what_a_terminal_sends() {
        assert_eq!(IntentMinter::classify(b"ls\r"), InputClass::Keys);
        assert_eq!(IntentMinter::classify(b"\x1b[A"), InputClass::Keys); // an arrow key, typed
        assert_eq!(
            IntentMinter::classify(b"\x1b[200~text\x1b[201~"),
            InputClass::Paste
        );
        assert_eq!(IntentMinter::classify(b"\x1b[?1;2c"), InputClass::Reply);
        assert_eq!(IntentMinter::classify(b"\x1b[>0;276;0c"), InputClass::Reply);
        assert_eq!(IntentMinter::classify(b"\x1b[12;40R"), InputClass::Reply);
        assert_eq!(IntentMinter::classify(b"\x1b[I"), InputClass::Reply);
        assert_eq!(
            IntentMinter::classify(b"\x1b]11;rgb:2525/3030/2b2b\x1b\\"),
            InputClass::Reply
        );
        assert_eq!(IntentMinter::classify(b"\x1b"), InputClass::Keys); // Esc pressed
    }
}
