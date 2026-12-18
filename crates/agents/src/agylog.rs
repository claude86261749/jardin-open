//! What a code session's agy log says (its `cli.log`): which conversation it's in (to resume),
//! your first message (a title), sign-in, errors, when it last did something, and every input
//! agy received (for the check that each one was sent by a person).
//!
//! agy writes glog lines: `I1203 11:40:36.112044   1266 input_loop.go:104] message`. Checked
//! against agy 1.5.21's logs (the tests read `tests/fixtures/agy-cli-1.5.21.log`).
//!
//! The log is read as it grows: [`parse`] takes the previous result and goes on from it.

use std::sync::LazyLock;

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::py;

/// The most errors kept (the last ones).
pub const ERRORS_KEPT: usize = 20;
/// The most inputs kept in [`AgyLog::inputs_seen`] (the last ones).
pub const INPUTS_KEPT: usize = 500;
/// How long a title is by default.
pub const TITLE_LIMIT: usize = 60;

static LINE: LazyLock<Regex> = LazyLock::new(|| {
    py::regex(r"^([IWEF])(\d\d)(\d\d) (\d\d):(\d\d):(\d\d)\.(\d+)\s+\d+ ([\w./-]+):\d+\] (.*)$")
});
const UUID: &str = r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
static CONV: LazyLock<Regex> = LazyLock::new(|| {
    py::regex(&format!(
        "(?:Created conversation|Streaming conversation|Forwarding (?:mid-turn )?user message (?:immediately )?to conversation|\
         found conversation|Sending user message to conversation) ({UUID})"
    ))
});
static INPUT: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r#"HandleUserInput called with text: (".*")\s*$"#));
static VERSION: LazyLock<Regex> = LazyLock::new(|| py::regex(r"Language server version: (\S+)"));
static AUTH: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r"applyAuthResult: email=(\S+), authMethod=(\w+)"));
const NOT_SIGNED: &str = "You are not logged into Antigravity";
static RUN_FAIL: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r"Run: attempt (\d+) failed \((.*)\)?$"));

/// What the log said so far. Serializes as the Python server's dict did, plus `inputs_seen`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgyLog {
    /// agy's language server version.
    pub version: Option<String>,
    /// The conversation it is in now (the last one named).
    pub conversation: Option<String>,
    /// Every conversation named, in the order first seen.
    pub conversations: Vec<String>,
    /// How many inputs agy received.
    pub inputs: u64,
    /// The first input that isn't a /command (the session's title).
    pub first_input: Option<String>,
    pub last_input: Option<String>,
    /// Whether agy is signed in (None: the log didn't say yet).
    pub signed_in: Option<bool>,
    pub email: Option<String>,
    /// The last [`ERRORS_KEPT`] errors.
    pub errors: Vec<LogError>,
    pub last_at: Option<f64>,
    pub first_at: Option<f64>,
    /// Every input agy received (`HandleUserInput called with text:`), in order, the last
    /// [`INPUTS_KEPT`] of them: what the human-input check compares with what people sent.
    #[serde(default)]
    pub inputs_seen: Vec<SeenInput>,
}

/// An error line of the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogError {
    pub at: f64,
    /// The message, cut to 300 characters.
    pub text: String,
}

/// An input agy received, and when (seconds since the epoch, from the log line's time).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenInput {
    pub at: f64,
    pub text: String,
}

/// Reads log lines; pass the previous result as `prior` to go on where it left off. `year` is
/// the year the lines are from (glog doesn't write it): this year if None. Lines that aren't
/// glog lines, or whose date doesn't exist, are skipped.
pub fn parse(
    lines: impl IntoIterator<Item = impl AsRef<str>>,
    year: Option<i32>,
    prior: Option<AgyLog>,
) -> AgyLog {
    let year = year.unwrap_or_else(|| Local::now().year());
    let mut out = prior.unwrap_or_default();
    for raw in lines {
        read_line(&mut out, raw.as_ref().trim_end_matches('\n'), year);
    }
    out
}

fn read_line(out: &mut AgyLog, line: &str, year: i32) {
    let Some(m) = LINE.captures(line) else { return };
    let Some(at) = line_time(&m, year).and_then(local_timestamp) else {
        return;
    };
    let sev = &m[1];
    let msg = &m[9];

    out.first_at = out.first_at.filter(|f| *f != 0.0).or(Some(at));
    out.last_at = Some(at);
    if let Some(v) = VERSION.captures(msg) {
        out.version = Some(v[1].to_string());
    }
    if let Some(c) = CONV.captures(msg) {
        let cid = c[1].to_string();
        if !out.conversations.contains(&cid) {
            out.conversations.push(cid.clone());
        }
        out.conversation = Some(cid);
    }
    if let Some(i) = INPUT.captures(msg) {
        let text = unquote(&i[1]);
        out.inputs += 1;
        out.last_input = Some(text.clone());
        if out.first_input.is_none() && !text.starts_with('/') {
            out.first_input = Some(text.clone());
        }
        out.inputs_seen.push(SeenInput { at, text });
        keep_last(&mut out.inputs_seen, INPUTS_KEPT);
    }
    if let Some(a) = AUTH.captures(msg) {
        out.signed_in = Some(true);
        out.email = Some(a[1].to_string());
    } else if msg.contains(NOT_SIGNED) && out.signed_in.is_none() {
        out.signed_in = Some(false);
    }
    if (sev == "E" || sev == "F" || RUN_FAIL.is_match(msg)) && !msg.contains("Monitor") {
        out.errors.push(LogError {
            at,
            text: msg.chars().take(300).collect(),
        });
        keep_last(&mut out.errors, ERRORS_KEPT);
    }
}

fn keep_last<T>(v: &mut Vec<T>, n: usize) {
    if v.len() > n {
        v.drain(..v.len() - n);
    }
}

/// A glog line's date and time (glog doesn't write the year), or None for one that doesn't exist.
fn line_time(m: &regex::Captures<'_>, year: i32) -> Option<NaiveDateTime> {
    let num = |i: usize| m[i].parse::<u32>().ok();
    // Microseconds: the first six digits, padded with zeros.
    let us: String = m[7].chars().take(6).collect();
    let us = format!("{us:0<6}").parse::<u32>().ok()?;
    NaiveDate::from_ymd_opt(year, num(2)?, num(3)?)?.and_hms_micro_opt(
        num(4)?,
        num(5)?,
        num(6)?,
        us,
    )
}

/// A wall-clock time in this machine's time zone (glog writes local time) as seconds since the
/// epoch, as Python's naive `datetime(...).timestamp()` gives it. In the hour skipped when
/// clocks go forward, the time is read with the offset from before the change, as Python does.
fn local_timestamp(naive: NaiveDateTime) -> Option<f64> {
    let local = match Local.from_local_datetime(&naive).earliest() {
        Some(t) => t,
        None => {
            let before = naive - chrono::Duration::hours(1);
            Local.from_local_datetime(&before).earliest()? + chrono::Duration::hours(1)
        }
    };
    Some(local.timestamp() as f64 + f64::from(local.timestamp_subsec_micros()) / 1e6)
}

/// A Go `%q` string (as glog writes `HandleUserInput`'s text) as plain text: Go's escapes
/// (`\n`, `\"`, `\xNN`, `\uNNNN`, `\UNNNNNNNN`, ...) read back. Text that isn't one quoted
/// string comes back without its quotes.
///
/// The Python server rewrote `\x` and `\U` escapes into JSON's and parsed JSON, which misread
/// an escaped backslash followed by "x41" and gave up on `\a` and `\v`; this reads Go's quoting
/// itself, so the text compared by the human-input check is exactly what agy received. A `\xNN`
/// (a byte that isn't UTF-8) becomes U+00NN, as before.
pub fn unquote(go: &str) -> String {
    unquote_go(go).unwrap_or_else(|| go.trim_matches('"').to_string())
}

fn unquote_go(go: &str) -> Option<String> {
    let inner = go.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return None, // an unescaped quote: not one quoted string
            '\\' => {}
            c if (c as u32) < 0x20 => return None,
            c => {
                out.push(c);
                continue;
            }
        }
        let e = chars.next()?;
        let hex = |chars: &mut std::str::Chars<'_>, n: usize| char::from_u32(hex_digits(chars, n)?);
        let hex4 = |chars: &mut std::str::Chars<'_>| hex_digits(chars, 4);
        out.push(match e {
            'a' => '\u{7}',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            '\\' => '\\',
            '"' => '"',
            '/' => '/', // JSON's, which the Python server read these as
            'x' => hex(&mut chars, 2)?,
            'u' => match hex4(&mut chars)? {
                // A surrogate pair, as JSON writes characters beyond U+FFFF.
                hi @ 0xD800..=0xDBFF => {
                    let (Some('\\'), Some('u')) = (chars.next(), chars.next()) else {
                        return None;
                    };
                    let lo = hex4(&mut chars).filter(|lo| (0xDC00..=0xDFFF).contains(lo))?;
                    char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))?
                }
                cp => char::from_u32(cp)?,
            },
            'U' => hex(&mut chars, 8)?,
            _ => return None,
        });
    }
    Some(out)
}

/// The next `n` characters as a hexadecimal number.
fn hex_digits(chars: &mut std::str::Chars<'_>, n: usize) -> Option<u32> {
    let digits: String = chars.by_ref().take(n).collect();
    if digits.chars().count() != n || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(&digits, 16).ok()
}

/// A title from a message: its first line with something on it, cut to [`TITLE_LIMIT`]
/// characters (with "…"); None for nothing.
pub fn title_from(text: Option<&str>) -> Option<String> {
    title_from_limit(text, TITLE_LIMIT)
}

/// [`title_from`] with another limit.
pub fn title_from_limit(text: Option<&str>, limit: usize) -> Option<String> {
    let text = text.filter(|t| !t.is_empty())?;
    let first = py::splitlines(text)
        .into_iter()
        .map(py::strip)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    match first.char_indices().nth(limit) {
        Some((end, _)) => Some(format!("{}…", &first[..end])),
        None if first.is_empty() => None,
        None => Some(first.to_string()),
    }
}
