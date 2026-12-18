//! What a code session's agy is doing, read from its screen: for the list's state dot and the
//! chat view's option buttons only. Nothing in this crate acts on it or sends input anywhere;
//! answering a question is always a person's click (or keys typed in the terminal).
//!
//! agy 1.5.21's screens (`tests/fixtures/agy-screens-1.5.21.json`):
//!
//! - `signin`: "You are currently not signed in" with "Select login method", or the page asking
//!   for the authorization code
//! - `trust`: "Do you trust the contents of this project?"
//! - `choice`: a selection waiting for you: "↑/↓ Navigate · enter Select|Confirm" (permission
//!   requests, menus), or the /config panel ("←/→ Change"). For a selection, also its question,
//!   options and which one is highlighted (the chat view's buttons), when they read
//!   unambiguously: one aligned block of lines, one of them marked ">"
//! - `working`: the footer says "esc to cancel" while agy works (with the model on the right)
//! - `idle`: the prompt with "? for shortcuts", or you typing (the slash-command list)
//! - `starting`: nothing recognisable yet

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde::ser::SerializeMap;

use crate::py;

static RETRY: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r"Model unavailable \(attempt (\d+)/(\d+)\)"));
static WARN: LazyLock<Regex> = LazyLock::new(|| py::regex(r"^\s*⚠\s*(.+)$"));
static MARK: LazyLock<Regex> = LazyLock::new(|| py::regex(r"^(\s*[>❯]\s+)\S"));
static MODEL: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r"esc to (?:cancel|interrupt)\s{2,}(.+?)\s*$"));

/// What a marker on a line says the screen is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    Signin,
    Typing,
    Choice,
    Working,
    Idle,
    /// The lines around the prompt box.
    Prompt,
}

// agy draws inline: earlier screens (the trust question, "not signed in") stay visible above the
// prompt. So the state is the one whose marker is lowest on the screen.
static MARKERS: LazyLock<Vec<(Regex, Marker)>> = LazyLock::new(|| {
    vec![
        (
            py::regex(r"Select login method|paste the authorization code|authorization code\.\.\."),
            Marker::Signin,
        ),
        (py::regex(r"tab Complete"), Marker::Typing),
        (
            py::regex(r"←/→ Change|↑/↓ Navigate\s*·\s*enter (Select|Confirm)"),
            Marker::Choice,
        ),
        (
            py::regex(r"^\s*esc to (cancel|interrupt)\b"),
            Marker::Working,
        ),
        (py::regex(r"\? for shortcuts"), Marker::Idle),
        (py::regex(r"press ctrl\+c again to exit"), Marker::Idle),
        (py::regex(r"^─{20,}\s*$"), Marker::Prompt),
    ]
});

/// The states the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Starting,
    Signin,
    Trust,
    Choice,
    Working,
    Idle,
}

/// A selection on the screen, when it reads unambiguously.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    /// The nearest line ending in "?" a few lines up, else the line just above (None: nothing).
    pub question: Option<String>,
    /// The options' labels, as drawn.
    pub options: Vec<String>,
    /// Which one is highlighted.
    pub selected: usize,
}

/// What the screen says. Serializes as the Python server's dict: `{"state", "detail"}`, with
/// `"model"` (maybe null) when working, and `"question"`, `"options"`, `"selected"` when a
/// choice or the trust question reads unambiguously.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenState {
    pub state: State,
    pub detail: Option<String>,
    /// The model the footer names while working.
    pub model: Option<String>,
    pub choice: Option<Choice>,
}

impl ScreenState {
    fn new(state: State, detail: Option<String>) -> Self {
        Self {
            state,
            detail,
            model: None,
            choice: None,
        }
    }
}

impl Serialize for ScreenState {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("state", &self.state)?;
        m.serialize_entry("detail", &self.detail)?;
        if self.state == State::Working {
            m.serialize_entry("model", &self.model)?;
        }
        if let Some(c) = &self.choice {
            m.serialize_entry("question", &c.question)?;
            m.serialize_entry("options", &c.options)?;
            m.serialize_entry("selected", &c.selected)?;
        }
        m.end()
    }
}

const SIGNIN: &str = "agy needs a Google sign-in";

/// Reads the screen's lines (top to bottom).
pub fn read<S: AsRef<str>>(lines: &[S]) -> ScreenState {
    let rows: Vec<&str> = lines
        .iter()
        .map(|l| l.as_ref().trim_end_matches(py::is_space))
        .collect();
    // Each marker's lowest line, in the order first found (ties go to the first found).
    let mut found: Vec<(Marker, usize)> = Vec::new();
    for (i, l) in rows.iter().enumerate() {
        for (rx, marker) in MARKERS.iter() {
            if rx.is_match(l) {
                match found.iter_mut().find(|(m, _)| m == marker) {
                    Some(f) => f.1 = i,
                    None => found.push((*marker, i)),
                }
            }
        }
    }
    // The lowest marker wins; a prompt box only counts when nothing else is below it.
    let Some(&(mut marker, at)) = found
        .iter()
        .rev()
        .max_by_key(|(m, i)| (*i, *m != Marker::Prompt))
    else {
        return ScreenState::new(State::Starting, None);
    };
    let row_of = |m: Marker| found.iter().find(|(x, _)| *x == m).map(|(_, i)| *i);
    let typing_just_above =
        row_of(Marker::Typing).is_some_and(|typing| at > typing && at - typing <= 3);
    if marker == Marker::Working && typing_just_above {
        marker = Marker::Typing; // the slash-command list has an "esc to cancel" of its own under it
    }
    match marker {
        Marker::Signin => ScreenState::new(State::Signin, Some(SIGNIN.into())),
        Marker::Choice => read_choice(&rows, at),
        Marker::Working => read_working(&rows, at),
        Marker::Typing | Marker::Prompt => ScreenState::new(State::Idle, None),
        Marker::Idle => {
            let warn = rows
                .iter()
                .rev()
                .find_map(|l| WARN.captures(l).map(|c| py::strip(&c[1]).to_string()));
            ScreenState::new(State::Idle, warn)
        }
    }
}

fn read_choice(rows: &[&str], at: usize) -> ScreenState {
    let above = &rows[at.saturating_sub(14)..at];
    if rows[at.saturating_sub(40)..at]
        .iter()
        .any(|l| py::strip(l) == "Settings")
    {
        return ScreenState::new(
            State::Choice,
            Some("agy's settings (/config) are open".into()),
        );
    }
    if above.iter().any(|l| l.contains("Select login method")) {
        return ScreenState::new(State::Signin, Some(SIGNIN.into()));
    }
    let choice = options(rows, at);
    if above
        .iter()
        .any(|l| l.contains("Do you trust the contents of this project?"))
    {
        let mut st = ScreenState::new(
            State::Trust,
            Some("agy asks whether to trust the folder".into()),
        );
        st.choice = choice;
        return st;
    }
    let q = above
        .iter()
        .rev()
        .map(|l| py::strip(l))
        .find(|l| l.ends_with('?'));
    let mut st = ScreenState::new(
        State::Choice,
        Some(q.unwrap_or("agy is waiting for a choice").to_string()),
    );
    st.choice = choice;
    st
}

fn read_working(rows: &[&str], at: usize) -> ScreenState {
    let near = rows[at.saturating_sub(10)..=at].join("\n");
    let detail = RETRY
        .captures(&near)
        .map(|m| format!("the model is unavailable; try {} of {}", &m[1], &m[2]));
    let mut st = ScreenState::new(State::Working, detail);
    st.model = MODEL.captures(rows[at]).map(|m| m[1].to_string());
    st
}

/// How far a line is indented, in characters.
fn indent(line: &str) -> usize {
    line.chars().count() - line.trim_start_matches(py::is_space).chars().count()
}

/// The selection above the footer on row `at`: its question, options and the highlighted one,
/// or None when it doesn't read unambiguously (then it's answered in the terminal).
pub fn options<S: AsRef<str>>(rows: &[S], at: usize) -> Option<Choice> {
    let row = |i: usize| rows[i].as_ref();
    let blank = |i: usize| py::strip(row(i)).is_empty();
    // The block of lines just above the footer (i ends on the line above the block, or None).
    let mut i = at.checked_sub(1);
    while let Some(k) = i.filter(|&k| blank(k)) {
        i = k.checked_sub(1);
    }
    let mut block: Vec<&str> = Vec::new();
    while let Some(k) = i.filter(|&k| !blank(k)) {
        block.insert(0, row(k));
        i = k.checked_sub(1);
    }
    let marked: Vec<usize> = (0..block.len())
        .filter(|&k| MARK.is_match(block[k]))
        .collect();
    let &[mark] = marked.as_slice() else {
        return None;
    };
    let col = MARK.captures(block[mark])?[1].chars().count();
    // The options are the aligned lines around the marked one; anything above them (a question
    // without a blank line under it) isn't one.
    let mut first = mark;
    while first > 0 && indent(block[first - 1]) == col {
        first -= 1;
    }
    let mut last = mark;
    while last + 1 < block.len() && indent(block[last + 1]) == col {
        last += 1;
    }
    if last + 1 != block.len() {
        return None;
    }
    let labels: Vec<String> = block[first..=last]
        .iter()
        .map(|l| py::strip(&l.chars().skip(col).collect::<String>()).to_string())
        .collect();
    if !(2..=12).contains(&labels.len()) {
        return None;
    }
    // The question: the nearest line ending in "?" a few lines up, else the line just above.
    let mut lead: Vec<String> = block[..first]
        .iter()
        .map(|l| py::strip(l).to_string())
        .collect();
    let floor = at.saturating_sub(30);
    let mut j = i;
    while let Some(k) = j.filter(|&k| k >= floor && lead.len() < 6) {
        if !blank(k) {
            lead.insert(0, py::strip(row(k)).to_string());
        }
        j = k.checked_sub(1);
    }
    let question = lead
        .iter()
        .rev()
        .find(|l| l.ends_with('?'))
        .or(lead.last())
        .cloned();
    Some(Choice {
        question,
        options: labels,
        selected: mark - first,
    })
}
