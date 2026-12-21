//! pi's conversation, read from its own session file, as the chat view's model
//! ([`crate::convmodel`]).
//!
//! pi keeps each conversation in `<session dir>/<time>_<id>.jsonl`, the format pi documents
//! (`docs/session-format.md`, version 3): one JSON object per line, appended as pi goes. The
//! first line is the header (`{"type": "session", "id", "cwd", ...}`); the others are entries
//! that form a tree by id/parentId: messages (user, assistant, toolResult, bashExecution,
//! custom, system), compaction, branch_summary, model_change, thinking_level_change,
//! session_info (a name), and entries that show nothing (usage, custom, label, context_edit).
//! The conversation shown is the path from the last entry back to the root, as pi shows it when
//! it opens the file again.
//!
//! pi writes a message only once it is complete, so a reply coming in isn't in the file yet:
//! the session's pi has an extension (`agents/pi_live.ts`) that writes the reply so far, the
//! tools running and whether pi is working, to a file of its own ([`LIVE`]), read here on top of
//! the file.
//!
//! The file is only appended to, so it's read on from where the last read ended; if it gets
//! shorter or is another file (pi rewrote it, to migrate it), it is read again from the start.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value};

use crate::convmodel::{
    Assistant, Block, Body, Budget, Change, Command, Compaction, CompactionKind, Edit, Entry,
    ImageBlock, Notice, NoticeKind, ThinkingBlock, ToolCall, ToolKind, ToolResult, Usage,
    UserInput, first_line, text_of,
};
use crate::py;

/// The extension's file, in the session's live folder.
pub const LIVE: &str = "live.json";

static EXITED: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r"\n*Command exited with code (-?\d+)\s*\z"));

/// A tool's kind from its name.
pub fn tool_kind(name: &str) -> ToolKind {
    let n = name.to_lowercase();
    match n.as_str() {
        "bash" => ToolKind::Bash,
        "read" => ToolKind::Read,
        "edit" => ToolKind::Edit,
        "write" => ToolKind::Write,
        "grep" | "find" | "ls" | "exa_search" => ToolKind::Search,
        "web_search" | "web_fetch" | "fetch" => ToolKind::Web,
        "todo" => ToolKind::Plan,
        "question" | "ask" => ToolKind::Ask,
        "subagent" | "task" => ToolKind::Task,
        _ if n.starts_with("mcp__") || n.starts_with("mcp_") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

/// The verb the view shows for a kind of tool (else the tool's name).
fn verb_of(kind: ToolKind, name: &str) -> String {
    match kind {
        ToolKind::Bash => "Ran",
        ToolKind::Read => "Read",
        ToolKind::Edit => "Edited",
        ToolKind::Write => "Wrote",
        ToolKind::Search => "Searched",
        ToolKind::Web => "Fetched",
        ToolKind::Plan => "Plan",
        ToolKind::Ask => "Asked",
        ToolKind::Task => "Task",
        ToolKind::Mcp => "Called",
        ToolKind::Other => name,
    }
    .to_string()
}

/// Whether an entry type is one the chat shows.
fn shown_type(t: &str) -> bool {
    matches!(
        t,
        "message"
            | "compaction"
            | "branch_summary"
            | "custom_message"
            | "model_change"
            | "thinking_level_change"
    )
}

/// A message's timestamp (ms) or an entry's (ISO 8601), as seconds since the epoch.
fn secs(ts: Option<&Value>) -> Option<f64> {
    match ts? {
        Value::Number(n) => {
            let t = n.as_f64()?;
            Some(if t > 1e11 { t / 1000.0 } else { t })
        }
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) if !s.is_empty() => iso_secs(s),
        _ => None,
    }
}

/// An ISO 8601 time, as Python's `datetime.fromisoformat` (with "Z" for UTC) reads the forms
/// pi writes; one without a zone is this machine's local time.
fn iso_secs(s: &str) -> Option<f64> {
    use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
    let s = s.replace('Z', "+00:00");
    let of = |t: DateTime<chrono::FixedOffset>| {
        t.timestamp() as f64 + f64::from(t.timestamp_subsec_micros()) / 1e6
    };
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M%:z",
    ] {
        if let Ok(t) = DateTime::parse_from_str(&s, f) {
            return Some(of(t));
        }
    }
    let local = |n: NaiveDateTime| {
        Local
            .from_local_datetime(&n)
            .earliest()
            .map(|t| t.timestamp() as f64 + f64::from(t.timestamp_subsec_micros()) / 1e6)
    };
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(n) = NaiveDateTime::parse_from_str(&s, f) {
            return local(n);
        }
    }
    NaiveDate::parse_from_str(&s, "%Y-%m-%d")
        .ok()
        .and_then(|d| local(d.and_hms_opt(0, 0, 0)?))
}

fn str_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(String::from)
}

/// A text field as Python's `x.get(k) or ""` gives it.
fn text_or_empty(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").to_string()
}

/// pi's content (a string, or text/image/thinking/toolCall blocks) as the model's blocks.
fn blocks(content: Option<&Value>, budget: &mut Budget) -> Vec<Block> {
    match content {
        Some(Value::String(s)) if s.is_empty() => Vec::new(),
        Some(Value::String(s)) => vec![Block::text(budget.cut(s))],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|b| block(b, budget))
            .collect(),
        _ => Vec::new(),
    }
}

fn block(b: &Map<String, Value>, budget: &mut Budget) -> Option<Block> {
    Some(match b.get("type").and_then(Value::as_str)? {
        "text" => Block::text(budget.cut(&text_or_empty(b.get("text")))),
        "thinking" => Block::Thinking(ThinkingBlock {
            text: budget.cut(&text_or_empty(b.get("thinking"))),
            seconds: None,
            redacted: py::truthy(b.get("redacted")).then_some(true),
        }),
        "toolCall" => {
            let name = name_of(b.get("name"));
            let mut call = ToolCall::new(
                str_of(b.get("id")),
                name.clone(),
                tool_kind(&name),
                b.get("arguments"),
            );
            call.arguments = budget.cut_args(&call.arguments);
            Block::ToolCall(call)
        }
        "image" => {
            let data = text_or_empty(b.get("data"));
            Block::Image(ImageBlock {
                mime: b
                    .get("mimeType")
                    .filter(|m| py::truthy(Some(m)))
                    .map_or_else(|| "image".into(), |m| py::py_str(Some(m))),
                bytes: (data.chars().count() * 3 / 4) as u64,
                data: budget.is_whole().then_some(data),
                path: None,
            })
        }
        _ => return None,
    })
}

/// A tool's name as Python's `str(x or "?")` gives it.
fn name_of(v: Option<&Value>) -> String {
    if py::truthy(v) {
        py::py_str(v)
    } else {
        "?".into()
    }
}

fn usage(u: Option<&Value>) -> Option<Usage> {
    let u = u?.as_object()?;
    let get = |k: &str| u.get(k).cloned().unwrap_or(Value::Null);
    let cost = match u.get("cost") {
        Some(Value::Object(c)) => c.get("total").cloned().unwrap_or(Value::Null),
        other => other.cloned().unwrap_or(Value::Null),
    };
    Some(Usage {
        input: get("input"),
        output: get("output"),
        cache_read: get("cacheRead"),
        cache_write: get("cacheWrite"),
        cost,
    })
}

/// A reply of the model (`busy`: still coming in, from the live file).
fn assistant(
    id: &str,
    m: &Map<String, Value>,
    at: Option<f64>,
    budget: &mut Budget,
    busy: bool,
) -> Entry {
    let stop = m.get("stopReason").and_then(Value::as_str);
    let model = m
        .get("responseModel")
        .filter(|v| py::truthy(Some(v)))
        .or(m.get("model"));
    let mut error = None;
    if py::truthy(m.get("errorMessage")) && matches!(stop, Some("error" | "aborted")) {
        error = Some(py::py_str(m.get("errorMessage")));
    }
    if stop == Some("deferred") {
        error = Some("The provider is still working on this reply (deferred)".into());
    }
    let body = Assistant {
        content: blocks(m.get("content"), budget),
        model: str_of(model),
        provider: str_of(m.get("provider")),
        stop_reason: if busy || stop == Some("pending") {
            None
        } else {
            stop.map(String::from)
        },
        usage: usage(m.get("usage")),
        error,
    };
    Entry {
        id: id.into(),
        seq: 0,
        at,
        busy,
        cut: None,
        body: Body::Assistant(Box::new(body)),
    }
}

/// A tool's result, with what the view shows read out of its call and result.
fn tool_result(
    id: &str,
    m: &Map<String, Value>,
    call: Option<ToolCall>,
    at: Option<f64>,
    budget: &mut Budget,
    busy: bool,
) -> Entry {
    let name = if py::truthy(m.get("toolName")) {
        py::py_str(m.get("toolName"))
    } else {
        call.as_ref()
            .map(|c| c.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "?".into())
    };
    let kind = tool_kind(&name);
    let call_id = str_of(m.get("toolCallId"));
    let call = call
        .unwrap_or_else(|| ToolCall::with_args(call_id.clone(), name.clone(), kind, Map::new()));
    let args = call.arguments.clone();
    let arg = |k: &str| args.get(k).and_then(Value::as_str);
    let mut content = blocks(m.get("content"), budget);
    let mut text = text_of(m.get("content"));
    let err = py::truthy(m.get("isError"));
    let details = m.get("details").and_then(Value::as_object);
    let mut r = ToolResult::new(
        call_id,
        name.clone(),
        kind,
        call.clone(),
        err,
        Vec::new(),
        verb_of(kind, &name),
    );
    if kind == ToolKind::Bash {
        let mut exit = None;
        let exited = EXITED
            .captures(&text)
            .and_then(|x| Some((x.get(0)?.start(), x[1].parse::<i64>().ok()?)));
        if let Some((start, code)) = exited {
            exit = Some(code);
            text.truncate(start);
        } else if !busy {
            exit = Some(i64::from(err));
        }
        r.command = Some(Command {
            command: arg("command").unwrap_or("").to_string(),
            cwd: None,
            exit,
            output: Some(budget.cut(&text)),
            background: false,
            title: None,
        });
        content.retain(|b| !matches!(b, Block::Text(_))); // the output is in command
    } else if matches!(kind, ToolKind::Read | ToolKind::Edit | ToolKind::Write) {
        if let Some(path) = arg("path") {
            r.files = Some(vec![path.to_string()]);
        }
    }
    if kind == ToolKind::Edit {
        let one = [Value::Object(args.clone())];
        let edits = match args.get("edits") {
            Some(Value::Array(list)) => list.as_slice(),
            _ => &one,
        };
        r.edits = Some(
            edits
                .iter()
                .filter_map(Value::as_object)
                .filter(|e| e.contains_key("oldText") || e.contains_key("newText"))
                .map(|e| Edit {
                    old: budget.cut(&text_or_empty(e.get("oldText"))),
                    new: budget.cut(&text_or_empty(e.get("newText"))),
                })
                .collect(),
        );
        if let Some(diff) = details.and_then(|d| d.get("diff")).and_then(Value::as_str) {
            r.diff = Some(budget.cut(diff));
        }
    } else if kind == ToolKind::Write {
        r.written = arg("content").map(String::from); // already cut with the call's arguments
    }
    if matches!(kind, ToolKind::Edit | ToolKind::Write | ToolKind::Read) && !err {
        r.summary = Some(first_line(&text, crate::convmodel::TARGET));
    }
    if err {
        let line = first_line(&text, 400);
        r.error = Some(if line.is_empty() {
            "The tool failed".into()
        } else {
            line
        });
    }
    if details
        .and_then(|d| d.get("truncation"))
        .is_some_and(Value::is_object)
    {
        r.truncated = Some(true);
    }
    r.content = content;
    Entry {
        id: id.into(),
        seq: 0,
        at,
        busy,
        cut: None,
        body: Body::ToolResult(Box::new(r)),
    }
}

fn notice(
    id: &str,
    at: Option<f64>,
    what: NoticeKind,
    title: Option<String>,
    text: String,
) -> Entry {
    Entry {
        id: id.into(),
        seq: 0,
        at,
        busy: false,
        cut: None,
        body: Body::Notice(Notice { what, title, text }),
    }
}

fn compaction(
    id: &str,
    at: Option<f64>,
    kind: CompactionKind,
    summary: String,
    tokens_before: Option<Value>,
) -> Entry {
    let body = Body::Compaction(Compaction {
        kind,
        summary,
        tokens_before,
        number: None,
    });
    Entry {
        id: id.into(),
        seq: 0,
        at,
        busy: false,
        cut: None,
        body,
    }
}

/// How an entry of the file is shown, compared from one read to the next: a file entry by
/// when it was made (it doesn't change once made), a live one by what it holds.
#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Made(u64),
    Live(Box<Entry>),
}

/// Follows one pi session file (and the live file next to it): [`Conversation::changes`] gives
/// the entries new or changed since the last call, and a gone one for one no longer shown.
#[derive(Debug)]
pub struct Conversation {
    path: PathBuf,
    live: Option<PathBuf>,
    file: FileState,
    /// What was sent: entry id to how, in the order sent.
    shown: IndexMap<String, Shown>,
    /// The next number for a made entry.
    serial: u64,
}

/// What has been read of the file; read again from the start when the file is replaced.
#[derive(Debug, Default)]
struct FileState {
    pos: u64,
    ino: Option<(u64, u64)>,
    /// id -> entry, as in the file.
    raw: HashMap<String, Map<String, Value>>,
    /// id -> line number.
    order: HashMap<String, i64>,
    /// The last entry: the leaf.
    last: Option<String>,
    /// id -> the model's entry (cut), made once, with its serial.
    made: HashMap<String, Option<(u64, Entry)>>,
    /// toolCallId -> its toolCall block.
    calls: HashMap<String, ToolCall>,
    /// toolCallIds with a result in the file.
    results: HashSet<String>,
    name: Option<String>,
    lines: i64,
}

impl Conversation {
    /// Follows `path`; `live` is the extension's file (see [`LIVE`]), if the session has one.
    pub fn new(path: impl Into<PathBuf>, live: Option<PathBuf>) -> Self {
        Self {
            path: path.into(),
            live,
            file: FileState::default(),
            shown: IndexMap::new(),
            serial: 0,
        }
    }

    /// The file followed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The conversation's name (/name), if it has one.
    pub fn name(&self) -> Option<&str> {
        self.file.name.as_deref()
    }

    /// Read one window of the active branch, without constructing a whole-file follower.
    /// A cursor carries the exclusive byte boundary and the next parent to look for.
    /// Byte positions give stopped pages stable ordering without counting all preceding lines.
    pub fn page(
        mut self,
        before: Option<&str>,
        limit: usize,
    ) -> std::io::Result<(Vec<Entry>, Option<String>)> {
        use std::io::Error;
        let mut file = File::open(&self.path)?;
        let len = file.metadata()?.len();
        let invalid = || {
            Error::new(
                std::io::ErrorKind::InvalidInput,
                "History changed; reload the conversation",
            )
        };
        let (mut pos, mut parent) = if let Some(cursor) = before {
            let (offset, id) = cursor.split_once(':').ok_or_else(invalid)?;
            let end = offset.parse::<u64>().map_err(|_| invalid())?;
            if end > len || id.is_empty() {
                return Err(invalid());
            }
            (end, Some(id.to_owned()))
        } else {
            (len, None)
        };
        let mut ids = Vec::new();
        let mut next = None;
        let mut end = None;
        let mut block = vec![0; 65536];
        // Scan backwards for line boundaries. Ignore an unterminated tail, as read() does.
        // Read a spanning line once rather than repeatedly copying a large tool result.
        'blocks: while pos > 0 {
            let n = pos.min(block.len() as u64) as usize;
            pos -= n as u64;
            file.seek(SeekFrom::Start(pos))?;
            file.read_exact(&mut block[..n])?;
            for i in (0..n).rev() {
                let offset = pos + i as u64;
                if offset != 0 && block[i] != b'\n' {
                    continue;
                }
                let Some(stop) = end.replace(offset) else {
                    continue;
                };
                let start = if offset == 0 { 0 } else { offset + 1 };
                if stop <= start {
                    continue;
                }
                let mut spanning;
                let line = if stop <= pos + n as u64 {
                    &block[(start - pos) as usize..(stop - pos) as usize]
                } else {
                    spanning = vec![0; (stop - start) as usize];
                    file.seek(SeekFrom::Start(start))?;
                    file.read_exact(&mut spanning)?;
                    &spanning[..]
                };
                let Ok(Value::Object(e)) = serde_json::from_slice(line) else {
                    continue;
                };
                if e.get("type").and_then(Value::as_str) == Some("session") {
                    continue;
                }
                let Some(id) = e.get("id").and_then(Value::as_str).map(str::to_owned) else {
                    continue;
                };
                if parent.as_ref().is_some_and(|p| p != &id) {
                    continue;
                }
                parent = e
                    .get("parentId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                self.file.lines = start as i64;
                self.take(e);
                if self.entry(&id, &mut Budget::cutting()).is_some() {
                    ids.push(id);
                }
                let Some(p) = &parent else { break 'blocks };
                if ids.len() >= limit {
                    next = Some(format!("{start}:{p}"));
                    break 'blocks;
                }
            }
        }
        // Calls precede results in the file; resolve them after reading both.
        let mut entries: Vec<_> = ids
            .iter()
            .rev()
            .filter_map(|id| self.made(id).map(|(_, entry)| entry))
            .collect();
        if before.is_none() {
            self.file.lines = len as i64;
            entries.extend(self.live_entries(self.live_state().as_ref(), &mut Budget::cutting()));
        }
        Ok((entries, next))
    }

    // ------------------------------------------------------------ reading the file

    fn read(&mut self) {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return;
        };
        let ino = file_id(&meta);
        if self.file.ino.is_some() && (Some(ino) != self.file.ino || meta.len() < self.file.pos) {
            self.file = FileState::default();
        }
        self.file.ino = Some(ino);
        if meta.len() == self.file.pos {
            return;
        }
        let mut chunk = Vec::new();
        let read = File::open(&self.path).and_then(|mut f| {
            f.seek(SeekFrom::Start(self.file.pos))
                .and_then(|_| f.read_to_end(&mut chunk))
        });
        if read.is_err() {
            return;
        }
        // A line pi is still writing waits for the next read.
        let Some(end) = chunk.iter().rposition(|&b| b == b'\n').map(|i| i + 1) else {
            return;
        };
        self.file.pos += end as u64;
        for line in split_lines(&chunk[..end]) {
            self.file.lines += 1;
            if let Ok(Value::Object(e)) = serde_json::from_slice::<Value>(line) {
                self.take(e);
            }
        }
    }

    fn take(&mut self, e: Map<String, Value>) {
        let f = &mut self.file;
        if e.get("type").and_then(Value::as_str) == Some("session") {
            return; // the header
        }
        let Some(id) = e.get("id").and_then(Value::as_str).map(String::from) else {
            return;
        };
        let typ = e.get("type").and_then(Value::as_str);
        if typ == Some("session_info") {
            if let Some(name) = e.get("name").and_then(Value::as_str) {
                f.name = Some(py::strip(name).to_string()).filter(|n| !n.is_empty());
            }
        }
        if typ == Some("message") {
            let m = e.get("message").and_then(Value::as_object);
            let role = m.and_then(|m| m.get("role")).and_then(Value::as_str);
            if role == Some("toolResult") {
                if let Some(cid) = m
                    .and_then(|m| m.get("toolCallId"))
                    .and_then(Value::as_str)
                    .filter(|c| !c.is_empty())
                {
                    f.results.insert(cid.to_string());
                }
            }
            if role == Some("assistant") {
                for b in m
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(b) = b.as_object() else { continue };
                    let cid = b
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|c| !c.is_empty());
                    if let (Some("toolCall"), Some(cid)) =
                        (b.get("type").and_then(Value::as_str), cid)
                    {
                        let name = name_of(b.get("name"));
                        let call = ToolCall::new(
                            Some(cid.to_string()),
                            name.clone(),
                            tool_kind(&name),
                            b.get("arguments"),
                        );
                        f.calls.insert(cid.to_string(), call);
                    }
                }
            }
        }
        f.order.insert(id.clone(), f.lines);
        f.raw.insert(id.clone(), e);
        f.last = Some(id);
    }

    /// The entries from the root to the leaf (the last one written).
    fn path_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        // An empty id or parentId ends the path, as in the Python server.
        let mut cur = self.file.last.clone().filter(|s| !s.is_empty());
        while let Some(id) = cur {
            let Some(e) = self.file.raw.get(&id) else {
                break;
            };
            if !seen.insert(id.clone()) {
                break;
            }
            cur = e
                .get("parentId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            out.push(id);
        }
        out.reverse();
        out
    }

    // ------------------------------------------------------------ entries

    /// One entry of the file as the model's, or None for one that shows nothing.
    fn entry(&self, id: &str, budget: &mut Budget) -> Option<Entry> {
        let e = self.file.raw.get(id)?;
        let t = e
            .get("type")
            .and_then(Value::as_str)
            .filter(|t| shown_type(t))?;
        let mut at = secs(e.get("timestamp"));
        let mut d = match t {
            "message" => {
                let empty = Map::new();
                let m = e
                    .get("message")
                    .and_then(Value::as_object)
                    .unwrap_or(&empty);
                at = secs(m.get("timestamp")).filter(|t| *t != 0.0).or(at);
                self.message(id, m, at, budget)?
            }
            "compaction" => compaction(
                id,
                at,
                CompactionKind::Compaction,
                budget.cut(&text_or_empty(e.get("summary"))),
                Some(e.get("tokensBefore").cloned().unwrap_or(Value::Null)),
            ),
            "branch_summary" => compaction(
                id,
                at,
                CompactionKind::Branch,
                budget.cut(&text_or_empty(e.get("summary"))),
                None,
            ),
            "custom_message" => {
                if !py::truthy(e.get("display")) {
                    return None;
                }
                notice(
                    id,
                    at,
                    NoticeKind::Custom,
                    str_of(e.get("customType")),
                    budget.cut(&text_of(e.get("content"))),
                )
            }
            "model_change" => {
                let parts: Vec<&str> = [e.get("provider"), e.get("modelId")]
                    .into_iter()
                    .filter_map(|v| v.and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .collect();
                notice(
                    id,
                    at,
                    NoticeKind::Model,
                    Some("Model".into()),
                    parts.join("/"),
                )
            }
            _ => {
                // thinking_level_change
                let level = if py::truthy(e.get("thinkingLevel")) {
                    py::py_str(e.get("thinkingLevel"))
                } else {
                    String::new()
                };
                notice(
                    id,
                    at,
                    NoticeKind::Thinking,
                    Some("Thinking level".into()),
                    level,
                )
            }
        };
        d.seq = self.file.order.get(id).copied().unwrap_or(0);
        Some(d)
    }

    fn message(
        &self,
        id: &str,
        m: &Map<String, Value>,
        at: Option<f64>,
        budget: &mut Budget,
    ) -> Option<Entry> {
        let role = m.get("role");
        Some(match role.and_then(Value::as_str) {
            Some("user") => {
                let content = blocks(m.get("content"), budget);
                Entry {
                    id: id.into(),
                    seq: 0,
                    at,
                    busy: false,
                    cut: None,
                    body: Body::User { content },
                }
            }
            Some("assistant") => assistant(id, m, at, budget, false),
            Some("toolResult") => {
                let cid = m.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let call = self.file.calls.get(cid).cloned().map(|mut c| {
                    if !budget.is_whole() {
                        c.arguments = budget.cut_args(&c.arguments);
                    }
                    c
                });
                tool_result(id, m, call, at, budget, false)
            }
            Some("bashExecution") => {
                // A command you ran with ! in pi.
                let command = text_or_empty(m.get("command"));
                let call = ToolCall::with_args(
                    None,
                    "bash",
                    ToolKind::Bash,
                    Map::from_iter([("command".into(), Value::String(command.clone()))]),
                );
                let mut r = ToolResult::new(
                    None,
                    "!",
                    ToolKind::Bash,
                    call,
                    py::truthy(m.get("exitCode")),
                    Vec::new(),
                    "You ran",
                );
                r.command = Some(Command {
                    command,
                    cwd: None,
                    exit: m.get("exitCode").and_then(Value::as_i64),
                    output: Some(budget.cut(&text_or_empty(m.get("output")))),
                    background: false,
                    title: None,
                });
                if py::truthy(m.get("cancelled")) {
                    r.error = Some("Cancelled".into());
                }
                Entry {
                    id: id.into(),
                    seq: 0,
                    at,
                    busy: false,
                    cut: None,
                    body: Body::ToolResult(Box::new(r)),
                }
            }
            Some("custom") => {
                if !py::truthy(m.get("display")) {
                    return None;
                }
                notice(
                    id,
                    at,
                    NoticeKind::Custom,
                    str_of(m.get("customType")),
                    budget.cut(&text_of(m.get("content"))),
                )
            }
            Some(r @ ("compactionSummary" | "branchSummary")) => {
                let kind = if r == "branchSummary" {
                    CompactionKind::Branch
                } else {
                    CompactionKind::Compaction
                };
                compaction(
                    id,
                    at,
                    kind,
                    budget.cut(&text_or_empty(m.get("summary"))),
                    None,
                )
            }
            Some("system") => return None, // the prompt and the tools pi sends: not part of the conversation
            _ => notice(
                id,
                at,
                NoticeKind::Unknown,
                Some(format!("pi message: {}", py::py_str(role))),
                budget.cut(&text_of(m.get("content"))),
            ),
        })
    }

    /// The model's entry for a file entry, cut, made once.
    fn made(&mut self, id: &str) -> Option<(u64, Entry)> {
        if !self.file.made.contains_key(id) {
            let mut budget = Budget::cutting();
            let d = self.entry(id, &mut budget).map(|mut d| {
                if budget.left_out() > 0 {
                    d.cut = Some(budget.left_out());
                }
                self.serial += 1;
                (self.serial, d)
            });
            self.file.made.insert(id.to_string(), d);
        }
        self.file.made.get(id).cloned().flatten()
    }

    // ------------------------------------------------------------ what pi is doing right now

    /// The extension's file, if it's about this conversation (or no conversation file yet).
    fn live_state(&self) -> Option<Map<String, Value>> {
        let text = std::fs::read(self.live.as_ref()?).ok()?;
        let Value::Object(d) = serde_json::from_slice(&text).ok()? else {
            return None;
        };
        if py::truthy(d.get("sessionFile")) {
            let f = py::py_str(d.get("sessionFile"));
            let base = f.rsplit('/').next().unwrap_or("");
            if Some(std::ffi::OsStr::new(base)) != self.path.file_name() {
                return None;
            }
        }
        Some(d)
    }

    fn live_entries(&self, live: Option<&Map<String, Value>>, budget: &mut Budget) -> Vec<Entry> {
        let Some(live) = live.filter(|l| l.get("state").and_then(Value::as_str) == Some("working"))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let seq = self.file.lines + 1;
        if let Some(m) = live.get("message").and_then(Value::as_object) {
            if m.get("role").and_then(Value::as_str) == Some("assistant") {
                let mut d = assistant("live:reply", m, secs(m.get("timestamp")), budget, true);
                d.seq = seq;
                out.push(d);
            }
        }
        let tools = live
            .get("tools")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for (i, tl) in tools.iter().enumerate() {
            let Some(tl) = tl.as_object().filter(|t| py::truthy(t.get("id"))) else {
                continue;
            };
            let tid = py::py_str(tl.get("id"));
            if self.file.results.contains(&tid) {
                continue; // its result is in the file already
            }
            let name = tl.get("name");
            let call = self.file.calls.get(&tid).cloned().unwrap_or_else(|| {
                let n = if py::truthy(name) {
                    py::py_str(name)
                } else {
                    "?".into()
                };
                let kind_of = if py::truthy(name) {
                    py::py_str(name)
                } else {
                    String::new()
                };
                ToolCall::new(
                    Some(tid.clone()),
                    n,
                    tool_kind(&kind_of),
                    tl.get("arguments"),
                )
            });
            let output = if py::truthy(tl.get("output")) {
                py::py_str(tl.get("output"))
            } else {
                String::new()
            };
            let msg = Map::from_iter([
                ("toolCallId".to_string(), Value::String(tid.clone())),
                ("toolName".to_string(), name.cloned().unwrap_or(Value::Null)),
                ("isError".to_string(), Value::Bool(false)),
                (
                    "content".to_string(),
                    serde_json::json!([{"type": "text", "text": output}]),
                ),
            ]);
            let mut d = tool_result(
                &format!("live:tool:{tid}"),
                &msg,
                Some(call),
                secs(tl.get("started")),
                budget,
                true,
            );
            d.seq = seq + 1 + i as i64;
            out.push(d);
        }
        out
    }

    // ------------------------------------------------------------ following it

    /// The conversation shown: the file's path, then what pi is doing (if it's working).
    pub fn entries(&mut self) -> Vec<Entry> {
        self.read();
        let mut out: Vec<Entry> = self
            .path_ids()
            .iter()
            .filter_map(|id| self.made(id).map(|(_, e)| e))
            .collect();
        // Live entries are cut, but don't say so (as before).
        out.extend(self.live_entries(self.live_state().as_ref(), &mut Budget::cutting()));
        out
    }

    /// The entries new or changed since the last call, and the ones no longer shown.
    pub fn changes(&mut self) -> Vec<Change> {
        self.read();
        let mut now: Vec<(Entry, Shown)> = Vec::new();
        let mut ids = HashSet::new();
        for id in self.path_ids() {
            // Avoid cloning every historical message and tool output on every live tick.
            if let Some(Some((serial, _))) = self.file.made.get(&id) {
                if self.shown.get(&id) == Some(&Shown::Made(*serial)) {
                    ids.insert(id);
                    continue;
                }
            }
            if let Some((serial, e)) = self.made(&id) {
                let how = if id.starts_with("live:") {
                    Shown::Live(Box::new(e.clone()))
                } else {
                    Shown::Made(serial)
                };
                now.push((e, how));
            }
        }
        for e in self.live_entries(self.live_state().as_ref(), &mut Budget::cutting()) {
            now.push((e.clone(), Shown::Live(Box::new(e))));
        }
        let mut out = Vec::new();
        for (e, how) in now {
            ids.insert(e.id.clone());
            if self.shown.get(&e.id) != Some(&how) {
                self.shown.insert(e.id.clone(), how);
                out.push(Change::Entry(e));
            }
        }
        let gone: Vec<String> = self
            .shown
            .keys()
            .filter(|i| !ids.contains(*i))
            .cloned()
            .collect();
        for id in gone {
            self.shown.shift_remove(&id);
            out.push(Change::Gone(id));
        }
        out
    }

    /// Its name (/name), else its first message (of what has been read).
    pub fn title(&self) -> Option<String> {
        if let Some(name) = &self.file.name {
            return Some(name.clone());
        }
        for id in self.path_ids() {
            let e = &self.file.raw[&id];
            let m = e.get("message").and_then(Value::as_object);
            if e.get("type").and_then(Value::as_str) == Some("message")
                && m.and_then(|m| m.get("role")).and_then(Value::as_str) == Some("user")
            {
                let t = first_line(&text_of(m.and_then(|m| m.get("content"))), 80);
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
        None
    }

    /// One entry with nothing cut (images with their data).
    pub fn full(&mut self, id: &str) -> Option<Entry> {
        self.read();
        if id.starts_with("live:") {
            let live = self.live_state();
            return self
                .live_entries(live.as_ref(), &mut Budget::Whole)
                .into_iter()
                .find(|d| d.id == id);
        }
        self.entry(id, &mut Budget::Whole)
    }

    /// Every message a person sent pi in this file, oldest first: the user messages of every
    /// branch (pi received them all), whole.
    pub fn user_inputs(&mut self) -> Vec<UserInput> {
        self.read();
        let f = &self.file;
        let mut ids: Vec<&String> = f.raw.keys().collect();
        ids.sort_by_key(|id| f.order.get(*id).copied().unwrap_or(0));
        ids.into_iter()
            .filter_map(|id| {
                let e = f.raw.get(id)?;
                let m = e.get("message").and_then(Value::as_object)?;
                if e.get("type").and_then(Value::as_str) != Some("message")
                    || m.get("role").and_then(Value::as_str) != Some("user")
                {
                    return None;
                }
                let at = secs(m.get("timestamp"))
                    .filter(|t| *t != 0.0)
                    .or_else(|| secs(e.get("timestamp")));
                Some(UserInput {
                    id: id.clone(),
                    at,
                    text: text_of(m.get("content")),
                })
            })
            .collect()
    }
}

/// The file's identity (device, inode), to notice when pi put another file in its place.
#[cfg(unix)]
fn file_id(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn file_id(meta: &std::fs::Metadata) -> (u64, u64) {
    // No inode: the creation time stands in for it.
    let created = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    (0, created.map_or(0, |d| d.as_nanos() as u64))
}

/// Lines as Python's `bytes.splitlines()` splits them: at \n, \r and \r\n.
fn split_lines(b: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\n' => {
                out.push(&b[start..i]);
                start = i + 1;
            }
            b'\r' => {
                out.push(&b[start..i]);
                if b.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < b.len() {
        out.push(&b[start..]);
    }
    out
}

/// The whole conversation as the model, oldest first.
pub fn read_all(path: &Path) -> Vec<Entry> {
    Conversation::new(path, None).entries()
}

/// The session folder's conversation pi wrote to last.
pub fn newest(folder: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for e in std::fs::read_dir(folder).ok()?.flatten() {
        let p = e.path();
        let named = p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(".jsonl"));
        if !named || !p.is_file() {
            continue;
        }
        let Ok(mtime) = p.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
            best = Some((mtime, p));
        }
    }
    best.map(|(_, p)| p)
}

/// A conversation's name (/name), else its first message, for the session's title.
pub fn title(path: &Path) -> Option<String> {
    let mut c = Conversation::new(path, None);
    c.read();
    c.title()
}
