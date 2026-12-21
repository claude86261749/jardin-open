//! agy's conversation, read from its own file as a chat (for the session's chat view: read
//! only; the file is opened read-only and never written).
//!
//! agy 1.5.21 keeps each conversation in `~/.gemini/antigravity-cli/conversations/<id>.db`, a
//! SQLite file whose `steps` table is the trajectory: one row per step, with the step's type and
//! status as columns and the whole step as a protobuf message (`step_payload`). The format isn't
//! published; the layout below was read from real conversations and agy's own enum names
//! (`CORTEX_STEP_TYPE_*`, `CORTEX_STEP_STATUS_*` in the binary), and is checked against agy
//! 1.5.21 only, like the guard. The protobuf is read without a schema ([`fields`]).
//!
//! A step (`step_payload`): 1 type, 4 status, 5 metadata (1 created: seconds, nanos; 4 the tool
//! call: 1 id, 2 name, 3 JSON), and one field by type:
//!
//! - 19 USER_INPUT: 2 your text
//! - 20 PLANNER_RESPONSE: 1 the reply (Markdown), 3 a summary of its thinking, 7 tool calls,
//!   11 how long it thought (seconds, nanos)
//! - 140 GENERIC (a tool): 1 arguments (1 key, 2 value), 2 the result: 1 text, 3 how agy shows
//!   it (5 verb, 9 items: 1 text or 2/4 a file (1 uri), 10 details: 1 Markdown or 3 a command:
//!   1 command, 2 folder, 3 exit code, 4 output; update_steps: 1 title, 2 a checklist);
//!   148 a command still running in the background (4 command, 7 title, 3 output);
//!   31 the tool's error (2 text); 147 ask_question: 1.22.1 questions (1 text, 2 options:
//!   1 key 2 label, 4 answer)
//! - 114 SYSTEM_MESSAGE: 1 text, 2.1 a title, 3 its kind (task_notification, ...)
//! - 24 ERROR_MESSAGE: 3.2 text
//! - 30 CHECKPOINT: agy summarised the conversation so far: 1 number, 5 the summary, 11..12 the
//!   steps it covers
//!
//! Steps a rewind took back are CLEARED and left out of the chat. [`Step`] is a row as agy has
//! it; [`model`] maps it onto the shared conversation model ([`crate::convmodel`]).
//!
//! Where a malformed step would have made the Python server raise (a number where a message
//! was expected), this reads nothing there instead.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::convmodel::{
    Assistant, Block, Body, Budget, Change, Command, Compaction, CompactionKind, Edit, Entry,
    Notice, NoticeKind, Question, QuestionOption, ThinkingBlock, ToolCall, ToolKind, ToolResult,
    UserInput,
};
use crate::py;

/// The longest text kept per field (outputs, file contents); a longer one ends in "…".
pub const CUT: usize = 12_000;

static HEADER: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r"\A(?:(?:Created|Completed) At: [^\n]*\n)+"));
static FILE_URI: LazyLock<Regex> = LazyLock::new(|| py::regex(r"^file://"));

// ------------------------------------------------------------ protobuf, without a schema

/// A value of a protobuf field: a varint, or the bytes of the rest (length-delimited, and the
/// 8 and 4 bytes of the fixed-size types, which are read like bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldValue<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

impl<'a> FieldValue<'a> {
    fn bytes(self) -> Option<&'a [u8]> {
        match self {
            FieldValue::Bytes(b) => Some(b),
            FieldValue::Varint(_) => None,
        }
    }

    fn int(self) -> Option<i64> {
        match self {
            // As protobuf's int64 (and int32) have them: a negative number is its two's complement.
            FieldValue::Varint(v) => Some(v as i64),
            FieldValue::Bytes(_) => None,
        }
    }
}

/// A message's fields: field number to its values, in order.
pub type Fields<'a> = BTreeMap<u64, Vec<FieldValue<'a>>>;

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut n: u64 = 0;
    let mut shift = 0u32;
    loop {
        let c = *b.get(*i)?;
        *i += 1;
        if shift < 64 {
            n |= u64::from(c & 0x7F) << shift;
        }
        if c & 0x80 == 0 {
            return Some(n);
        }
        shift += 7;
    }
}

/// A message's fields: {number: [values]}. Anything that doesn't parse as a message gives none.
pub fn fields(b: &[u8]) -> Fields<'_> {
    parse_fields(b).unwrap_or_default()
}

fn parse_fields(b: &[u8]) -> Option<Fields<'_>> {
    let mut out = Fields::new();
    let mut i = 0;
    while i < b.len() {
        let key = varint(b, &mut i)?;
        let (f, wire) = (key >> 3, key & 7);
        if f == 0 {
            return None;
        }
        let v = match wire {
            0 => FieldValue::Varint(varint(b, &mut i)?),
            1 | 5 => {
                let n = if wire == 1 { 8 } else { 4 };
                let v = b.get(i..i + n)?;
                i += n;
                FieldValue::Bytes(v)
            }
            2 => {
                let n = usize::try_from(varint(b, &mut i)?).ok()?;
                let end = i.checked_add(n).filter(|&e| e <= b.len())?;
                let v = &b[i..end];
                i = end;
                FieldValue::Bytes(v)
            }
            _ => return None,
        };
        out.entry(f).or_default().push(v);
    }
    Some(out)
}

/// The first value at a path of field numbers (`get(b, &[24, 3, 2])`).
fn get<'a>(b: Option<&'a [u8]>, path: &[u64]) -> Option<FieldValue<'a>> {
    let mut cur = FieldValue::Bytes(b?);
    for f in path {
        cur = *fields(cur.bytes()?).get(f)?.first()?;
    }
    Some(cur)
}

/// The message at a path.
fn msg<'a>(b: Option<&'a [u8]>, path: &[u64]) -> Option<&'a [u8]> {
    get(b, path)?.bytes()
}

/// Every value of one field.
fn all(b: Option<&[u8]>, f: u64) -> Vec<FieldValue<'_>> {
    b.map(|b| fields(b).remove(&f).unwrap_or_default())
        .unwrap_or_default()
}

/// A time (seconds, nanos) as seconds since the epoch.
fn time(b: Option<&[u8]>) -> Option<f64> {
    let f = fields(b?);
    let FieldValue::Varint(secs) = *f.get(&1)?.first()? else {
        return None;
    };
    let nanos = match f.get(&2).and_then(|v| v.first()) {
        Some(FieldValue::Varint(n)) => *n,
        _ => 0,
    };
    Some(secs as f64 + nanos as f64 / 1e9)
}

// ------------------------------------------------------------ texts, cut or whole

/// Reads one step's texts: cut to [`CUT`] characters (with "…") while following the file, whole
/// for one step asked for in full; counting what was left out, so the step says it was cut.
struct Texts {
    limit: Option<usize>,
    left_out: usize,
}

impl Texts {
    fn new(limit: Option<usize>) -> Self {
        Self { limit, left_out: 0 }
    }

    fn text(&mut self, v: Option<FieldValue<'_>>) -> Option<String> {
        let s = String::from_utf8_lossy(v?.bytes()?).into_owned();
        let Some(limit) = self.limit else {
            return Some(s);
        };
        match s.char_indices().nth(limit) {
            None => Some(s),
            Some((end, _)) => {
                self.left_out += s[end..].chars().count();
                Some(format!("{}…", &s[..end]))
            }
        }
    }

    /// A text, "" for none.
    fn or_empty(&mut self, v: Option<FieldValue<'_>>) -> String {
        self.text(v).unwrap_or_default()
    }

    /// A text, None for none or "".
    fn nonempty(&mut self, v: Option<FieldValue<'_>>) -> Option<String> {
        self.text(v).filter(|s| !s.is_empty())
    }
}

// ------------------------------------------------------------ steps

/// A step's status, as agy names them.
fn status_name(status: i64) -> String {
    match status {
        0 => "unspecified",
        1 => "pending",
        2 => "running",
        3 => "done",
        4 => "invalid",
        5 => "cleared",
        6 => "canceled",
        7 => "error",
        8 => "generating",
        9 => "waiting",
        11 => "queued",
        12 => "interrupted",
        other => return other.to_string(),
    }
    .to_string()
}

fn is_busy(status: &str) -> bool {
    matches!(
        status,
        "pending" | "running" | "generating" | "waiting" | "queued"
    )
}

/// The verb agy's own view uses for a tool, when the step doesn't say.
fn verb_of(tool: &str) -> &str {
    match tool {
        "run_command" => "Ran",
        "read_file" => "Read",
        "edit_file" => "Edited",
        "write_file" => "Created",
        "search_web" => "Searched",
        "manage_task" => "Checked task",
        "update_steps" => "Plan",
        "schedule" => "Timed",
        "call_mcp_tool" => "Called",
        "ask_question" => "Asked",
        other => other,
    }
}

/// One row of `steps`, as agy has it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub idx: i64,
    pub status: String,
    /// Still being written or run.
    pub busy: bool,
    pub at: Option<f64>,
    /// Characters left out of its texts (none: nothing was cut).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<usize>,
    #[serde(flatten)]
    pub kind: StepKind,
}

/// What a step is, by its type.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StepKind {
    /// Your message.
    User {
        text: String,
    },
    /// The model's reply: its text, its thinking and for how long, and the tools it called.
    Reply {
        text: String,
        thinking: Option<String>,
        thought_s: Option<f64>,
        calls: Vec<String>,
        tool_calls: Vec<StepToolCall>,
    },
    /// A tool's run.
    Tool(Box<ToolStep>),
    /// A message from agy itself.
    System {
        text: String,
        title: Option<String>,
        what: Option<String>,
    },
    Error {
        text: String,
    },
    /// agy summarised the conversation so far.
    Checkpoint {
        number: Option<i64>,
        text: String,
        covers: [Option<i64>; 2],
    },
    /// A step type this doesn't read yet.
    Unknown {
        #[serde(rename = "type")]
        step_type: i64,
    },
}

/// A tool call in a reply.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepToolCall {
    pub id: Option<String>,
    pub name: String,
    /// The arguments as agy wrote them (JSON).
    pub args: Value,
}

/// A tool's run, as agy shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolStep {
    pub tool: String,
    pub call_id: Option<String>,
    /// The arguments (all texts), without agy's `toolSummary`.
    pub args: Map<String, Value>,
    pub verb: String,
    pub summary: Option<String>,
    /// What the tool gave the model, without agy's time header.
    pub result: Option<String>,
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<StepCommand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub questions: Option<Vec<Question>>,
}

/// A command a tool ran.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepCommand {
    pub command: String,
    pub cwd: Option<String>,
    pub exit: Option<i64>,
    pub output: Option<String>,
}

/// A command still running in the background.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Background {
    pub title: Option<String>,
    pub command: Option<String>,
    pub output: Option<String>,
}

/// What changed in agy's steps: a step new or changed, or one gone (deleted, or cleared by a
/// rewind after it was shown).
#[derive(Debug, Clone, PartialEq)]
pub enum StepChange {
    Step(Step),
    Gone(i64),
}

impl StepChange {
    fn idx(&self) -> i64 {
        match self {
            StepChange::Step(s) => s.idx,
            StepChange::Gone(i) => *i,
        }
    }
}

/// One row of `steps` as a [`Step`], or None when it isn't shown (cleared by a rewind). Texts
/// are cut to `limit` characters (None: whole), and the step says how much was left out.
pub fn step(
    idx: i64,
    step_type: i64,
    status: i64,
    payload: Option<&[u8]>,
    limit: Option<usize>,
) -> Option<Step> {
    let status = status_name(status);
    if status == "cleared" {
        return None;
    }
    let mut t = Texts::new(limit);
    let meta = msg(payload, &[5]);
    let at = time(msg(meta, &[1]));
    let kind = match step_type {
        14 => {
            let u = msg(payload, &[19]);
            let text = t
                .nonempty(get(u, &[2]))
                .or_else(|| t.nonempty(get(u, &[3, 1])))
                .unwrap_or_default();
            StepKind::User { text }
        }
        15 => reply(&mut t, msg(payload, &[20])),
        132 => StepKind::Tool(Box::new(tool(&mut t, payload, meta))),
        101 => {
            let m = msg(payload, &[114]);
            StepKind::System {
                text: t.or_empty(get(m, &[1])),
                title: t.text(get(m, &[2, 1])),
                what: t.text(get(m, &[3])),
            }
        }
        17 => {
            let text = t
                .nonempty(get(payload, &[24, 3, 2]))
                .or_else(|| t.nonempty(get(payload, &[24, 1])))
                .unwrap_or_else(|| "agy reported an error".into());
            StepKind::Error { text }
        }
        23 => {
            let c = msg(payload, &[30]);
            let int = |f| get(c, &[f]).and_then(FieldValue::int);
            StepKind::Checkpoint {
                number: int(1),
                text: t.or_empty(get(c, &[5])),
                covers: [int(11), int(12)],
            }
        }
        other => StepKind::Unknown { step_type: other },
    };
    let busy = is_busy(&status);
    Some(Step {
        idx,
        status,
        busy,
        at,
        cut: (t.left_out > 0).then_some(t.left_out),
        kind,
    })
}

fn reply(t: &mut Texts, r: Option<&[u8]>) -> StepKind {
    let text = t.or_empty(get(r, &[1]));
    let thinking = t.text(get(r, &[3]));
    let thought_s = time(msg(r, &[11])).map(py::round1);
    let calls_raw = all(r, 7);
    let calls = calls_raw
        .iter()
        .map(|c| {
            t.nonempty(get(c.bytes(), &[2]))
                .unwrap_or_else(|| "?".into())
        })
        .collect();
    let tool_calls = calls_raw
        .iter()
        .map(|c| {
            let c = c.bytes();
            let args = match get(c, &[3]) {
                Some(FieldValue::Bytes(json)) if !json.is_empty() => {
                    serde_json::from_slice(json).unwrap_or_else(|_| Value::Object(Map::new()))
                }
                _ => Value::Object(Map::new()),
            };
            StepToolCall {
                id: t.text(get(c, &[1])),
                name: t.nonempty(get(c, &[2])).unwrap_or_else(|| "?".into()),
                args,
            }
        })
        .collect();
    StepKind::Reply {
        text,
        thinking,
        thought_s,
        calls,
        tool_calls,
    }
}

fn tool(t: &mut Texts, payload: Option<&[u8]>, meta: Option<&[u8]>) -> ToolStep {
    let call = msg(meta, &[4]);
    let name = t.nonempty(get(call, &[2])).unwrap_or_else(|| "?".into());
    let g = msg(payload, &[140]);
    let mut args = Map::new();
    for a in all(g, 1) {
        if let Some(k) = t.nonempty(get(a.bytes(), &[1])) {
            args.insert(k, Value::String(t.or_empty(get(a.bytes(), &[2]))));
        }
    }
    if args.is_empty() {
        // The call's own JSON, its values as texts.
        if let Some(FieldValue::Bytes(json)) =
            get(call, &[3]).filter(|v| v.bytes().is_some_and(|b| !b.is_empty()))
        {
            if let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(json) {
                args = m
                    .into_iter()
                    .map(|(k, v)| {
                        let v = match v {
                            Value::String(s) => Value::String(s),
                            other => Value::String(py::json_dumps(&other)),
                        };
                        (k, v)
                    })
                    .collect();
            }
        }
    }
    let res = msg(g, &[2]);
    let disp = msg(res, &[3]);
    let result = t
        .nonempty(get(res, &[1]))
        .map(|text| HEADER.replace(&text, "").into_owned());
    let mut summary = args
        .shift_remove("toolSummary")
        .and_then(|v| v.as_str().map(String::from));
    let verb = t
        .nonempty(get(disp, &[5]))
        .unwrap_or_else(|| verb_of(&name).to_string());
    let mut files: Vec<String> = Vec::new();
    let mut items: Vec<Option<String>> = Vec::new();
    for it in all(disp, 9) {
        let f = it.bytes().map(fields).unwrap_or_default();
        if let Some(first) = f.get(&1).and_then(|v| v.first()) {
            items.push(t.text(Some(*first)));
        }
        for k in [2, 4] {
            for v in f.get(&k).into_iter().flatten() {
                if let Some(uri) = t.nonempty(get(v.bytes(), &[1])) {
                    if !files.contains(&uri) {
                        files.push(uri);
                    }
                }
            }
        }
    }
    let files = files
        .into_iter()
        .map(|u| FILE_URI.replace(&u, "").into_owned())
        .collect();
    if let Some(first) = items.into_iter().next() {
        summary = summary.filter(|s| !s.is_empty()).or(first);
    }
    let det = msg(disp, &[10]);
    let mut command = None;
    let mut details = None;
    if let Some(cmd) = get(det, &[3]) {
        let cmd = cmd.bytes();
        let line = t
            .nonempty(get(cmd, &[1]))
            .or_else(|| {
                args.get("CommandLine")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            })
            .unwrap_or_default();
        command = Some(StepCommand {
            command: line,
            cwd: t.text(get(cmd, &[2])),
            exit: get(cmd, &[3]).and_then(FieldValue::int),
            output: t.text(get(cmd, &[4])),
        });
    } else if get(det, &[1]).is_some() {
        details = t.text(get(det, &[1]));
    }
    if name == "update_steps" && disp.is_some() {
        summary = t.nonempty(get(disp, &[1])).or(summary);
        details = t.text(get(disp, &[2]));
    }
    let background = msg(payload, &[148]).map(|bg| Background {
        title: t.text(get(Some(bg), &[7])),
        command: t.text(get(Some(bg), &[4])),
        output: t.text(get(Some(bg), &[3])),
    });
    let error = get(payload, &[31]).map(|err| {
        let err = err.bytes();
        t.nonempty(get(err, &[2]))
            .or_else(|| t.nonempty(get(err, &[3])))
            .unwrap_or_else(|| "failed".into())
    });
    let questions = get(payload, &[147]).map(|q| {
        let q = q.bytes();
        let list = msg(q, &[2, 22])
            .filter(|b| !b.is_empty())
            .or_else(|| msg(q, &[1, 22]));
        all(list, 1)
            .into_iter()
            .map(|one| {
                let one = one.bytes();
                let options = all(one, 2)
                    .into_iter()
                    .map(|o| QuestionOption {
                        key: t.text(get(o.bytes(), &[1])),
                        label: t.text(get(o.bytes(), &[2])),
                    })
                    .collect();
                Question {
                    question: t.text(get(one, &[1])),
                    options,
                    answer: t.text(get(one, &[4])),
                }
            })
            .collect::<Vec<_>>()
    });
    if summary.as_deref().is_none_or(str::is_empty) {
        let arg = |k: &str| args.get(k).and_then(Value::as_str);
        if let (true, Some(tool_name)) = (
            name == "call_mcp_tool",
            arg("ToolName").filter(|s| !s.is_empty()),
        ) {
            let server = arg("ServerName").filter(|s| !s.is_empty()).unwrap_or("?");
            summary = Some(format!("{server} › {tool_name}"));
        } else if let Some(first) = questions.as_ref().and_then(|qs| qs.first()) {
            summary = first.question.clone();
        } else if name == "search_web" {
            summary = arg("query").map(String::from);
        }
    }
    ToolStep {
        tool: name,
        call_id: t.text(get(call, &[1])),
        args,
        verb,
        summary,
        result,
        files,
        command,
        details,
        background,
        error,
        questions,
    }
}

// ------------------------------------------------------------ the file

/// Opens agy's file read-only, without creating anything next to it (agy writes it meanwhile,
/// in WAL mode): SQLite's `mode=ro` URI, the read-only flag, and `query_only` on top.
fn connect(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let uri = format!("file:{}?mode=ro", uri_path(path));
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let c = Connection::open_with_flags(uri, flags).ok()?;
    c.busy_timeout(Duration::from_secs(2)).ok()?;
    c.pragma_update(None, "query_only", 1).ok()?;
    Some(c)
}

/// A path as a `file:` URI's path: '%', '?' and '#' escaped (the Python server didn't, so a
/// folder with one of them in its name couldn't be read).
fn uri_path(path: &Path) -> String {
    let mut out = String::new();
    for c in path.to_string_lossy().chars() {
        match c {
            '%' => out.push_str("%25"),
            '?' => out.push_str("%3f"),
            '#' => out.push_str("%23"),
            c => out.push(c),
        }
    }
    out
}

/// A payload column as bytes (agy writes blobs; text is taken as its bytes, NULL as none).
fn payload_of(v: ValueRef<'_>) -> Option<Vec<u8>> {
    match v {
        ValueRef::Blob(b) | ValueRef::Text(b) => Some(b.to_vec()),
        _ => None,
    }
}

/// One step with nothing cut (the chat view's Show all), or None when it isn't there.
pub fn full_step(path: &Path, idx: i64) -> Option<Step> {
    let c = connect(path)?;
    let row = c
        .query_row(
            "select idx, step_type, status, step_payload from steps where idx=?",
            [idx],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    payload_of(r.get_ref(3)?),
                ))
            },
        )
        .ok()?;
    step(row.0, row.1, row.2, row.3.as_deref(), None)
}

/// One entry of the shared model with nothing cut (Show all).
pub fn full(path: &Path, id: &str) -> Option<Entry> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let s = full_step(path, id.parse().ok()?)?;
    Some(model(&s, Budget::Whole))
}

/// Walk the index backwards, skipping cleared steps without decoding older payloads.
pub fn page(
    path: &Path,
    before: Option<i64>,
    limit: usize,
) -> rusqlite::Result<(Vec<Entry>, Option<i64>)> {
    let c = connect(path).ok_or(rusqlite::Error::InvalidQuery)?;
    let mut q = c.prepare(
        "select idx, step_type, status, step_payload from steps where idx < ? order by idx desc",
    )?;
    let mut rows = q.query([before.unwrap_or(i64::MAX)])?;
    let mut entries = Vec::new();
    let mut next = None;
    while let Some(row) = rows.next()? {
        let payload = payload_of(row.get_ref(3)?);
        if let Some(s) = step(
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            payload.as_deref(),
            Some(CUT),
        ) {
            if entries.len() == limit {
                next = entries.last().map(|e: &Entry| e.seq);
                break;
            }
            entries.push(model(&s, Budget::cutting()));
        }
    }
    entries.reverse();
    Ok((entries, next))
}

/// The whole conversation as agy's steps, oldest first.
pub fn read_steps(path: &Path) -> Vec<Step> {
    Conversation::new(path)
        .step_changes()
        .into_iter()
        .filter_map(|c| match c {
            StepChange::Step(s) => Some(s),
            StepChange::Gone(_) => None,
        })
        .collect()
}

/// The whole conversation as the chat view's model, oldest first.
pub fn read_all(path: &Path) -> Vec<Entry> {
    read_steps(path)
        .iter()
        .map(|s| model(s, Budget::cutting()))
        .collect()
}

// ------------------------------------------------------------ onto the shared model

fn tool_kind(name: &str) -> ToolKind {
    match name {
        "run_command" => ToolKind::Bash,
        "read_file" | "view_file" => ToolKind::Read,
        "edit_file" => ToolKind::Edit,
        "write_file" => ToolKind::Write,
        "search_web" | "read_url" => ToolKind::Web,
        "grep_search" | "find_by_name" | "list_dir" => ToolKind::Search,
        "ask_question" => ToolKind::Ask,
        "update_steps" => ToolKind::Plan,
        "call_mcp_tool" => ToolKind::Mcp,
        "manage_task" | "schedule" => ToolKind::Task,
        _ => ToolKind::Other,
    }
}

/// agy's argument names as pi's where they mean the same (command, path), the rest as they are.
fn model_args(args: &Map<String, Value>) -> Map<String, Value> {
    let mut a = args.clone();
    if let Some(cmd) = a.get("CommandLine").cloned() {
        a.entry("command").or_insert(cmd);
    }
    for k in ["Path", "AbsolutePath", "TargetFile"] {
        if let Some(v) = a.get(k).filter(|v| py::truthy(Some(v))).cloned() {
            let v = match v {
                Value::String(s) => Value::String(FILE_URI.replace(&s, "").into_owned()),
                other => other,
            };
            a.entry("path").or_insert(v);
            break;
        }
    }
    a
}

/// One of agy's steps as the shared model's entry. With a cutting budget (following the file),
/// long call arguments are cut too and counted in `cut`.
pub fn model(d: &Step, mut budget: Budget) -> Entry {
    let mut cut = d.cut;
    let body = match &d.kind {
        StepKind::User { text } => Body::User {
            content: vec![Block::text(text.clone())],
        },
        StepKind::Reply {
            text,
            thinking,
            thought_s,
            tool_calls,
            ..
        } => {
            let mut content = Vec::new();
            if let Some(th) = thinking.as_ref().filter(|t| !t.is_empty()) {
                let seconds = thought_s.filter(|s| *s != 0.0);
                content.push(Block::Thinking(ThinkingBlock {
                    text: th.clone(),
                    seconds,
                    redacted: None,
                }));
            }
            if !text.is_empty() {
                content.push(Block::text(text.clone()));
            }
            for c in tool_calls {
                let kind = match tool_kind(&c.name) {
                    ToolKind::Other if c.name.starts_with("mcp") => ToolKind::Mcp,
                    k => k,
                };
                let args = c.args.as_object().map(model_args).unwrap_or_default();
                let mut call = ToolCall::with_args(c.id.clone(), c.name.clone(), kind, args);
                call.arguments = budget.cut_args(&call.arguments);
                content.push(Block::ToolCall(call));
            }
            let stop = if d.busy {
                None
            } else if d.status == "error" {
                Some("error")
            } else if matches!(d.status.as_str(), "canceled" | "interrupted") {
                Some("aborted")
            } else if !tool_calls.is_empty() {
                Some("toolUse")
            } else {
                Some("stop")
            };
            if budget.left_out() > 0 {
                cut = Some(cut.unwrap_or(0) + budget.left_out());
            }
            Body::Assistant(Box::new(Assistant {
                content,
                model: None,
                provider: None,
                stop_reason: stop.map(String::from),
                usage: None,
                error: None,
            }))
        }
        StepKind::Tool(t) => Body::ToolResult(Box::new(tool_result(t, &d.status))),
        StepKind::System { text, title, what } => Body::Notice(Notice {
            what: if what.as_deref() == Some("task_notification") {
                NoticeKind::Task
            } else {
                NoticeKind::System
            },
            title: title.clone(),
            text: text.clone(),
        }),
        StepKind::Error { text } => Body::Error {
            text: if text.is_empty() {
                "agy reported an error".into()
            } else {
                text.clone()
            },
        },
        StepKind::Checkpoint { number, text, .. } => Body::Compaction(Compaction {
            kind: CompactionKind::Compaction,
            summary: text.clone(),
            tokens_before: None,
            number: Some(*number),
        }),
        StepKind::Unknown { step_type } => Body::Notice(Notice {
            what: NoticeKind::Unknown,
            title: Some("agy step".into()),
            text: format!("A step this view can't read yet (type {step_type})"),
        }),
    };
    Entry {
        id: d.idx.to_string(),
        seq: d.idx,
        at: d.at,
        busy: d.busy,
        cut,
        body,
    }
}

fn tool_result(d: &ToolStep, status: &str) -> ToolResult {
    let name = d.tool.as_str();
    let kind = tool_kind(name);
    let args = model_args(&d.args);
    let call = ToolCall::with_args(d.call_id.clone(), name, kind, args.clone());
    let exit = d.command.as_ref().and_then(|c| c.exit);
    let failed = d.error.as_deref().is_some_and(|e| !e.is_empty())
        || status == "error"
        || exit.is_some_and(|x| x != 0);
    let content = d
        .result
        .as_ref()
        .filter(|r| !r.is_empty())
        .map(|r| vec![Block::text(r.clone())])
        .unwrap_or_default();
    let verb = if d.verb.is_empty() {
        name.to_string()
    } else {
        d.verb.clone()
    };
    let mut e = ToolResult::new(d.call_id.clone(), name, kind, call, failed, content, verb);
    e.summary = d.summary.clone().filter(|s| !s.is_empty());
    e.files = (!d.files.is_empty()).then(|| d.files.clone());
    let arg = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    if let Some(c) = &d.command {
        e.command = Some(Command {
            command: c.command.clone(),
            cwd: c.cwd.clone(),
            exit: c.exit,
            output: c.output.clone(),
            background: false,
            title: None,
        });
    } else if let Some(b) = &d.background {
        e.command = Some(Command {
            command: b.command.clone().unwrap_or_default(),
            cwd: None,
            exit: None,
            output: b.output.clone(),
            background: true,
            title: Some(b.title.clone()),
        });
    }
    if name == "edit_file" && (args.contains_key("Target") || args.contains_key("Replacement")) {
        e.edits = Some(vec![Edit {
            old: arg("Target").unwrap_or_default(),
            new: arg("Replacement").unwrap_or_default(),
        }]);
    } else if name == "write_file" {
        e.written = arg("Content")
            .or_else(|| arg("CodeContent"))
            .or_else(|| arg("FileContent"));
    }
    if d.questions.as_ref().is_some_and(|q| !q.is_empty()) {
        e.questions = d.questions.clone();
    }
    let details = d.details.clone().filter(|s| !s.is_empty());
    if name == "update_steps" && details.is_some() {
        e.plan = details;
    } else {
        e.details = details;
    }
    if let Some(err) = d.error.as_ref().filter(|s| !s.is_empty()) {
        e.error = Some(err.clone());
    } else if status == "canceled" {
        e.error = Some("Cancelled".into());
    }
    e
}

// ------------------------------------------------------------ following the file

/// Follows a conversation file: [`Conversation::changes`] gives the entries (the shared
/// model's) that are new or changed since the last call, and a gone one for a step a rewind
/// took back; [`Conversation::step_changes`] the same as agy's own steps.
#[derive(Debug)]
pub struct Conversation {
    path: PathBuf,
    /// Each step read: its status and payload length, to tell when it changed.
    seen: HashMap<i64, (i64, i64)>,
}

impl Conversation {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            seen: HashMap::new(),
        }
    }

    /// The file followed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The entries new or changed since the last call, and the ones gone.
    pub fn changes(&mut self) -> Vec<Change> {
        self.step_changes()
            .into_iter()
            .map(|c| match c {
                StepChange::Gone(i) => Change::Gone(i.to_string()),
                StepChange::Step(s) => Change::Entry(model(&s, Budget::cutting())),
            })
            .collect()
    }

    /// One entry with nothing cut (Show all).
    pub fn full(&self, id: &str) -> Option<Entry> {
        full(&self.path, id)
    }

    /// agy's steps new or changed since the last call, and the ones gone. Reads what it can:
    /// when agy is writing the file, the rest comes next time.
    pub fn step_changes(&mut self) -> Vec<StepChange> {
        let Some(c) = connect(&self.path) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // On an error, what was read so far, unsorted, as the Python server did.
        if self.read_changes(&c, &mut out).is_ok() {
            out.sort_by_key(StepChange::idx);
        }
        out
    }

    fn read_changes(&mut self, c: &Connection, out: &mut Vec<StepChange>) -> rusqlite::Result<()> {
        let mut marks: Vec<(i64, (i64, i64))> = Vec::new();
        {
            // The payload's length in bytes, as it is read below (whether stored as a blob or text).
            let mut q =
                c.prepare("select idx, status, length(cast(step_payload as blob)) from steps")?;
            let rows = q.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    (
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    ),
                ))
            })?;
            for row in rows {
                marks.push(row?);
            }
        }
        let present: HashMap<i64, (i64, i64)> = marks.iter().copied().collect();
        let todo: Vec<i64> = marks
            .iter()
            .filter(|(i, m)| self.seen.get(i) != Some(m))
            .map(|(i, _)| *i)
            .collect();
        let mut gone: Vec<i64> = self
            .seen
            .keys()
            .filter(|i| !present.contains_key(i))
            .copied()
            .collect();
        gone.sort_unstable();
        for i in gone {
            out.push(StepChange::Gone(i));
            self.seen.remove(&i);
        }
        for part in todo.chunks(200) {
            let placeholders = vec!["?"; part.len()].join(",");
            let mut q =
                c.prepare(&format!("select idx, step_type, status, step_payload from steps where idx in ({placeholders})"))?;
            let rows = q.query_map(rusqlite::params_from_iter(part), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    payload_of(r.get_ref(3)?),
                ))
            })?;
            for row in rows {
                let (idx, t, s, pay) = row?;
                let was_shown = self
                    .seen
                    .get(&idx)
                    .is_some_and(|(st, _)| status_name(*st) != "cleared");
                self.seen
                    .insert(idx, (s, pay.as_ref().map_or(0, |p| p.len() as i64)));
                match step(idx, t, s, pay.as_deref(), Some(CUT)) {
                    Some(d) => out.push(StepChange::Step(d)),
                    None if was_shown => out.push(StepChange::Gone(idx)),
                    None => {}
                }
            }
        }
        Ok(())
    }

    /// Every message a person sent agy in this conversation, oldest first: every USER_INPUT
    /// step, those a rewind took back included (agy received them all), whole.
    pub fn user_inputs(&self) -> Vec<UserInput> {
        let Some(c) = connect(&self.path) else {
            return Vec::new();
        };
        let read = || -> rusqlite::Result<Vec<UserInput>> {
            let mut q =
                c.prepare("select idx, step_payload from steps where step_type = 14 order by idx")?;
            let rows = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, payload_of(r.get_ref(1)?))))?;
            let mut out = Vec::new();
            for row in rows {
                let (idx, pay) = row?;
                let pay = pay.as_deref();
                let mut t = Texts::new(None);
                let u = msg(pay, &[19]);
                let text = t
                    .nonempty(get(u, &[2]))
                    .or_else(|| t.nonempty(get(u, &[3, 1])))
                    .unwrap_or_default();
                out.push(UserInput {
                    id: idx.to_string(),
                    at: time(msg(msg(pay, &[5]), &[1])),
                    text,
                });
            }
            Ok(out)
        };
        read().unwrap_or_default()
    }
}
