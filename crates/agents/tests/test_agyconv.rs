//! Reading agy's conversation file as a chat (`agyconv`), ported from the Python server's
//! `tests/test_agyconv.py`.
//!
//! Builds a conversation file laid out as agy 1.5.21 writes them (the steps and fields read from
//! real conversations, the text made up) and reads it back, following it as steps change. With
//! `AGY_CONV_DIR` set to a folder of real conversations (an agy state folder's
//! `antigravity-cli/conversations`) it also reads those: every step must read, on copies, so
//! agy's own files are never opened.

mod common;

use std::path::Path;

use common::Checks;
use jardin_agents::agyconv::{self, Conversation, StepChange, StepKind, ToolStep};
use jardin_agents::convmodel::{Block, Body, Change, Entry};
use jardin_agents::{ConversationReader, UserInput};
use rusqlite::Connection;
use serde_json::{Value, json};

// ------------------------------------------------------------ writing protobuf, for the fixture

fn varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (n & 0x7F) as u8;
        n >>= 7;
        out.push(b | if n != 0 { 0x80 } else { 0 });
        if n == 0 {
            return out;
        }
    }
}

/// A field's value: a varint, or bytes (a text or a message).
enum P {
    I(u64),
    B(Vec<u8>),
}

impl From<u64> for P {
    fn from(n: u64) -> Self {
        P::I(n)
    }
}
impl From<&str> for P {
    fn from(s: &str) -> Self {
        P::B(s.as_bytes().to_vec())
    }
}
impl From<String> for P {
    fn from(s: String) -> Self {
        P::B(s.into_bytes())
    }
}
impl From<Vec<u8>> for P {
    fn from(b: Vec<u8>) -> Self {
        P::B(b)
    }
}

/// `msg(vec![f(1, 14), f(2, "text")])`: ints as varints, the rest length-delimited.
fn msg(fields: Vec<(u64, P)>) -> Vec<u8> {
    let mut out = Vec::new();
    for (f, v) in fields {
        match v {
            P::I(n) => {
                out.extend(varint(f << 3));
                out.extend(varint(n));
            }
            P::B(b) => {
                out.extend(varint((f << 3) | 2));
                out.extend(varint(b.len() as u64));
                out.extend(b);
            }
        }
    }
    out
}

fn f(n: u64, v: impl Into<P>) -> (u64, P) {
    (n, v.into())
}

fn ts(sec: u64, ns: u64) -> Vec<u8> {
    msg(vec![f(1, sec), f(2, ns)])
}

fn step(
    t: u64,
    status: u64,
    body_field: u64,
    body: Vec<u8>,
    call: Option<(&str, &str)>,
    extra: Vec<(u64, P)>,
) -> Vec<u8> {
    let mut meta = vec![f(1, ts(1796316458, 5))];
    if let Some((name, json)) = call {
        meta.push(f(4, msg(vec![f(1, "call_1"), f(2, name), f(3, json)])));
    }
    let mut fields = vec![f(1, t), f(4, status), f(5, msg(meta)), f(body_field, body)];
    fields.extend(extra);
    msg(fields)
}

fn arg(k: &str, v: &str) -> (u64, P) {
    f(1, msg(vec![f(1, k), f(2, v)]))
}

const SCHEMA: &str = "CREATE TABLE `steps` (`idx` integer,`step_type` integer NOT NULL DEFAULT 0,`status` integer NOT NULL DEFAULT 0,\
    `has_subtrajectory` numeric NOT NULL DEFAULT false,`metadata` blob,`error_details` blob,`permissions` blob,\
    `task_details` blob,`render_info` blob,`step_payload` blob,`step_format` integer NOT NULL DEFAULT 0,PRIMARY KEY (`idx`))";

struct Fixture {
    rows: Vec<(u64, u64, Vec<u8>)>,
    user: Vec<u8>,
    run: Vec<u8>,
}

fn fixture() -> Fixture {
    let user = step(
        14,
        3,
        19,
        msg(vec![
            f(2, "Fix the build, please\nsecond line"),
            f(3, msg(vec![f(1, "Fix the build, please\nsecond line")])),
        ]),
        None,
        vec![],
    );
    let think = step(
        15,
        3,
        20,
        msg(vec![
            f(3, "Looking at the build files first"),
            f(7, msg(vec![f(1, "call_1"), f(2, "run_command")])),
            f(11, msg(vec![f(1, 2), f(2, 500_000_000)])),
        ]),
        None,
        vec![],
    );
    let cmd = msg(vec![
        f(1, "make test"),
        f(2, "/work/demo"),
        f(3, 2),
        f(4, "FAIL: test_x\r\n"),
    ]);
    let run_shown = msg(vec![
        f(5, "Ran"),
        f(6, "terminal"),
        f(9, msg(vec![f(1, "run the tests")])),
        f(10, msg(vec![f(3, cmd)])),
    ]);
    let run_result = msg(vec![
        f(
            1,
            "Created At: 2026-12-02T19:35:17Z\nCompleted At: 2026-12-02T19:35:19Z\nCommand exited with code 2.",
        ),
        f(3, run_shown),
    ]);
    let run = step(
        132,
        3,
        140,
        msg(vec![
            arg("CommandLine", "make test"),
            arg("toolSummary", "Run the tests"),
            f(2, run_result),
        ]),
        Some((
            "run_command",
            r#"{"CommandLine":"make test","toolSummary":"Run the tests"}"#,
        )),
        vec![],
    );
    let file = "file:///work/demo/build.sh";
    let edit_shown = msg(vec![
        f(5, "Edited"),
        f(9, msg(vec![f(2, msg(vec![f(1, file)]))])),
        f(
            9,
            msg(vec![f(
                4,
                msg(vec![f(1, file), f(2, msg(vec![f(1, 1), f(2, 1)]))]),
            )]),
        ),
    ]);
    let edit_result = msg(vec![
        f(1, "Created At: x\nCompleted At: y\nMade 1 replacement"),
        f(3, edit_shown),
    ]);
    let edit = step(
        132,
        3,
        140,
        msg(vec![
            arg("Path", "/work/demo/build.sh"),
            arg("Target", "old line"),
            arg("Replacement", "new line"),
            f(2, edit_result),
        ]),
        Some(("edit_file", "{}")),
        vec![],
    );
    let failed = step(
        132,
        7,
        140,
        msg(vec![f(1, msg(vec![f(1, "Path"), f(2, "/work/x")]))]),
        Some(("edit_file", "{}")),
        vec![f(
            31,
            msg(vec![f(2, "target content not found in the file")]),
        )],
    );
    let option = |k: &str, l: &str| f(2, msg(vec![f(1, k), f(2, l)]));
    let question = msg(vec![
        f(1, "Which one?"),
        option("1", "(Recommended) A"),
        option("2", "B"),
        f(4, "2"),
    ]);
    let ask = step(
        132,
        3,
        140,
        msg(vec![f(1, msg(vec![f(1, "questions"), f(2, "[]")]))]),
        Some(("ask_question", "{}")),
        vec![f(
            147,
            msg(vec![f(
                2,
                msg(vec![f(1, "q-1"), f(22, msg(vec![f(1, question)]))]),
            )]),
        )],
    );
    let mcp = step(
        132,
        3,
        140,
        msg(vec![
            f(1, msg(vec![f(1, "ServerName"), f(2, "colab")])),
            f(1, msg(vec![f(1, "ToolName"), f(2, "list_runtimes")])),
        ]),
        Some(("call_mcp_tool", "{}")),
        vec![],
    );
    let background = step(
        132,
        2,
        140,
        msg(vec![f(
            1,
            msg(vec![f(1, "CommandLine"), f(2, "sleep 100")]),
        )]),
        Some(("run_command", "{}")),
        vec![f(
            148,
            msg(vec![
                f(1, "c/task-9"),
                f(3, "still going"),
                f(4, "sleep 100"),
                f(7, "Wait a while"),
            ]),
        )],
    );
    let reply = step(
        15,
        3,
        20,
        msg(vec![
            f(1, "Done: the build **passes** now."),
            f(8, "Done: the build **passes** now."),
            f(12, 2),
        ]),
        None,
        vec![],
    );
    let system = step(
        101,
        3,
        114,
        msg(vec![
            f(1, "[Message] the task finished"),
            f(2, msg(vec![f(1, "Wait a while finished")])),
            f(3, "task_notification"),
        ]),
        None,
        vec![],
    );
    let error = step(
        17,
        3,
        24,
        msg(vec![f(
            3,
            msg(vec![
                f(2, "API error (attempt 1): transport error"),
                f(6, "x"),
            ]),
        )]),
        None,
        vec![],
    );
    let checkpoint = step(
        23,
        3,
        30,
        msg(vec![
            f(1, 1),
            f(5, "<summary>so far</summary>"),
            f(11, 0),
            f(12, 9),
        ]),
        None,
        vec![],
    );
    let cleared = step(
        14,
        5,
        19,
        msg(vec![f(2, "a message taken back")]),
        None,
        vec![],
    );
    let long = step(
        132,
        3,
        140,
        msg(vec![f(2, msg(vec![f(1, "x".repeat(agyconv::CUT + 50))]))]),
        Some(("read_file", "{}")),
        vec![],
    );
    let odd = msg(vec![f(1, 999), f(4, 3)]);
    let rows = vec![
        (14, 3, user.clone()),
        (15, 3, think),
        (132, 3, run.clone()),
        (132, 3, edit),
        (132, 7, failed),
        (132, 3, ask),
        (132, 3, mcp),
        (132, 2, background),
        (15, 3, reply),
        (101, 3, system),
        (17, 3, error),
        (23, 3, checkpoint),
        (14, 5, cleared),
        (132, 3, long),
        (999, 3, odd),
    ];
    Fixture { rows, user, run }
}

/// Writes the conversation as agy does (WAL), and keeps the writer open, as agy keeps it.
fn write_db(path: &Path, rows: &[(u64, u64, Vec<u8>)]) -> Connection {
    let c = Connection::open(path).expect("db");
    c.pragma_update(None, "journal_mode", "wal").expect("wal");
    c.execute(SCHEMA, []).expect("schema");
    for (i, (t, s, p)) in rows.iter().enumerate() {
        c.execute(
            "insert into steps(idx, step_type, status, step_payload) values (?,?,?,?)",
            rusqlite::params![i as i64, *t as i64, *s as i64, p],
        )
        .expect("insert");
    }
    c
}

fn steps_of(changes: Vec<StepChange>) -> std::collections::BTreeMap<i64, agyconv::Step> {
    changes
        .into_iter()
        .filter_map(|c| match c {
            StepChange::Step(s) => Some((s.idx, s)),
            StepChange::Gone(_) => None,
        })
        .collect()
}

fn tool(s: &agyconv::Step) -> &ToolStep {
    match &s.kind {
        StepKind::Tool(t) => t,
        other => panic!("not a tool step: {other:?}"),
    }
}

fn json(e: &impl serde::Serialize) -> Value {
    serde_json::to_value(e).expect("json")
}

#[test]
fn paged_history_matches_visible_steps() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("paged.db");
    let _w = write_db(&db, &fixture().rows);
    let mut before = None;
    let mut all = Vec::new();
    loop {
        let (mut entries, next) = agyconv::page(&db, before, 3).unwrap();
        assert!(!entries.is_empty() && entries.len() <= 3);
        entries.append(&mut all);
        all = entries;
        if next.is_none() {
            break;
        }
        before = next;
    }
    assert_eq!(all, agyconv::read_all(&db));
}

#[test]
fn agy_conversation_file() {
    let fx = fixture();
    let tmp = tempfile::tempdir().expect("tmp");
    let db = tmp.path().join("c.db");
    let w = write_db(&db, &fx.rows);
    let mut c = Checks::default();

    let mut conv = Conversation::new(&db);
    let by = steps_of(conv.step_changes());
    c.equal(
        "every step but the cleared one",
        by.keys().copied().collect::<Vec<_>>(),
        (0..15).filter(|i| *i != 12).collect(),
    );
    let s0 = json(&by[&0]);
    c.check(
        "your message",
        s0["kind"] == "user"
            && s0["text"] == "Fix the build, please\nsecond line"
            && s0["at"].as_f64().unwrap_or(0.0) > 1.7e9,
        &s0,
    );
    let s1 = json(&by[&1]);
    c.check(
        "thinking, and for how long",
        s1["kind"] == "reply"
            && s1["text"] == ""
            && s1["thinking"].as_str().unwrap_or("").starts_with("Looking")
            && s1["thought_s"] == 2.5
            && s1["calls"] == json!(["run_command"]),
        &s1,
    );
    let r = tool(&by[&2]);
    c.check(
        "a command: what, where, exit code, output",
        r.tool == "run_command"
            && r.verb == "Ran"
            && json(&r.command) == json!({"command": "make test", "cwd": "/work/demo", "exit": 2, "output": "FAIL: test_x\r\n"}),
        &r.command,
    );
    c.check(
        "a command: its summary, not as an argument",
        r.summary.as_deref() == Some("Run the tests") && !r.args.contains_key("toolSummary"),
        r,
    );
    c.equal(
        "a result without agy's time header",
        r.result.as_deref(),
        Some("Command exited with code 2."),
    );
    let e = tool(&by[&3]);
    c.check(
        "an edit: the file and the change",
        e.verb == "Edited"
            && e.files == ["/work/demo/build.sh"]
            && e.args["Target"] == "old line"
            && e.args["Replacement"] == "new line",
        e,
    );
    c.check(
        "a failed tool: its error",
        by[&4].status == "error"
            && tool(&by[&4]).error.as_deref() == Some("target content not found in the file"),
        &by[&4],
    );
    let q = tool(&by[&5]);
    c.check(
        "a question: options and your answer",
        json(&q.questions)
            == json!([{"question": "Which one?", "options": [{"key": "1", "label": "(Recommended) A"}, {"key": "2", "label": "B"}], "answer": "2"}])
            && q.summary.as_deref() == Some("Which one?"),
        q,
    );
    c.equal(
        "an MCP call: server › tool",
        tool(&by[&6]).summary.as_deref(),
        Some("colab › list_runtimes"),
    );
    let b = tool(&by[&7]);
    c.check(
        "a background command: busy, with its title",
        by[&7].busy
            && b.background.as_ref().is_some_and(|bg| {
                bg.title.as_deref() == Some("Wait a while")
                    && bg.output.as_deref() == Some("still going")
            }),
        &by[&7],
    );
    let s8 = json(&by[&8]);
    c.check(
        "a reply",
        s8["kind"] == "reply"
            && s8["text"] == "Done: the build **passes** now."
            && s8["thinking"].is_null(),
        &s8,
    );
    let s9 = json(&by[&9]);
    c.check(
        "a notice",
        s9["kind"] == "system"
            && s9["what"] == "task_notification"
            && s9["title"] == "Wait a while finished",
        &s9,
    );
    let s10 = json(&by[&10]);
    c.check(
        "an error",
        s10["kind"] == "error"
            && s10["text"]
                .as_str()
                .unwrap_or("")
                .contains("transport error"),
        &s10,
    );
    let s11 = json(&by[&11]);
    c.check(
        "a checkpoint",
        s11["kind"] == "checkpoint"
            && s11["covers"] == json!([0, 9])
            && s11["text"].as_str().unwrap_or("").contains("so far"),
        &s11,
    );
    let long = tool(&by[&13]).result.clone().unwrap_or_default();
    c.check(
        "long text is cut, and the step says by how much",
        long.chars().count() == agyconv::CUT + 1 && long.ends_with('…') && by[&13].cut == Some(50),
        (long.chars().count(), by[&13].cut),
    );
    c.check(
        "a step that wasn't cut doesn't say so",
        by[&0].cut.is_none() && by[&2].cut.is_none(),
        &by[&2],
    );
    let full = agyconv::full_step(&db, 13).expect("step 13");
    c.check(
        "Show all: the step in full",
        tool(&full).result.as_deref() == Some("x".repeat(agyconv::CUT + 50).as_str())
            && full.cut.is_none(),
        tool(&full).result.as_ref().map(String::len),
    );
    c.check(
        "Show all: a step that isn't there",
        agyconv::full_step(&db, 999).is_none(),
        (),
    );
    let again = steps_of(Conversation::new(&db).step_changes());
    c.equal(
        "reading on after Show all still cuts",
        again[&13].cut,
        Some(50),
    );
    c.check(
        "an unknown step type still shows",
        matches!(by[&14].kind, StepKind::Unknown { step_type: 999 }),
        &by[&14],
    );
    c.check(
        "nothing changed: nothing new",
        conv.step_changes().is_empty(),
        (),
    );

    // The same conversation as the shared model, what the chat view shows.
    let model: Vec<Entry> = agyconv::read_all(&db);
    let ids: Vec<String> = model.iter().map(|e| e.id.clone()).collect();
    c.check(
        "model: ids and order",
        ids == (0..15)
            .filter(|i| *i != 12)
            .map(|i: i64| i.to_string())
            .collect::<Vec<_>>()
            && model.iter().all(|e| e.seq.to_string() == e.id),
        &ids,
    );
    let m: std::collections::HashMap<String, Value> =
        model.iter().map(|e| (e.id.clone(), json(e))).collect();
    c.check(
        "model: your message",
        m["0"]["role"] == "user"
            && m["0"]["content"]
                == json!([{"type": "text", "text": "Fix the build, please\nsecond line"}]),
        &m["0"],
    );
    let th = &m["1"];
    c.check(
        "model: thinking is a block of the reply, with its time",
        th["role"] == "assistant"
            && th["content"][0]
                == json!({"type": "thinking", "text": s1["thinking"], "seconds": 2.5})
            && th["content"]
                .as_array()
                .and_then(|a| a.last())
                .is_some_and(|b| b["type"] == "toolCall")
            && th["stopReason"] == "toolUse",
        th,
    );
    let cmd = &m["2"];
    c.check(
        "model: a command",
        cmd["role"] == "toolResult"
            && cmd["tool"] == "bash"
            && cmd["isError"] == true
            && cmd["command"]["exit"] == 2
            && cmd["command"]["command"] == "make test"
            && cmd["call"]["target"] == "make test",
        cmd,
    );
    c.check(
        "model: an edit, as old and new",
        m["3"]["tool"] == "edit"
            && m["3"]["edits"] == json!([{"old": "old line", "new": "new line"}])
            && m["3"]["files"] == json!(["/work/demo/build.sh"])
            && m["3"]["call"]["arguments"]["path"] == "/work/demo/build.sh",
        &m["3"],
    );
    c.check(
        "model: a failed tool",
        m["4"]["isError"] == true && m["4"]["error"] == "target content not found in the file",
        &m["4"],
    );
    c.check(
        "model: a question",
        m["5"]["tool"] == "ask" && m["5"]["questions"][0]["answer"] == "2",
        &m["5"],
    );
    c.check(
        "model: an MCP call",
        m["6"]["tool"] == "mcp" && m["6"]["summary"] == "colab › list_runtimes",
        &m["6"],
    );
    c.check(
        "model: a background command, busy",
        m["7"]["busy"] == true
            && m["7"]["command"]["background"] == true
            && m["7"]["command"]["output"] == "still going",
        &m["7"],
    );
    c.check(
        "model: a reply",
        m["8"]["content"] == json!([{"type": "text", "text": "Done: the build **passes** now."}])
            && m["8"]["stopReason"] == "stop",
        &m["8"],
    );
    c.check(
        "model: a notice",
        m["9"]["role"] == "notice"
            && m["9"]["what"] == "task"
            && m["9"]["title"] == "Wait a while finished",
        &m["9"],
    );
    c.check(
        "model: an error",
        m["10"]["role"] == "error"
            && m["10"]["text"]
                .as_str()
                .unwrap_or("")
                .contains("transport error"),
        &m["10"],
    );
    c.check(
        "model: a checkpoint is a compaction",
        m["11"]["role"] == "compaction"
            && m["11"]["summary"].as_str().unwrap_or("").contains("so far"),
        &m["11"],
    );
    c.equal(
        "model: cut, and by how much",
        m["13"]["cut"].clone(),
        json!(50),
    );
    let full = agyconv::full(&db, "13")
        .map(|e| json(&e))
        .unwrap_or_default();
    c.check(
        "model: Show all",
        full["content"][0]["text"] == "x".repeat(agyconv::CUT + 50).as_str()
            && full.get("cut").is_none(),
        full.get("cut"),
    );
    c.check(
        "model: unknown step",
        m["14"]["role"] == "notice" && m["14"]["what"] == "unknown",
        &m["14"],
    );
    let mut mconv = Conversation::new(&db);
    mconv.changes();

    // agy works on: a step finishes, a new one comes, and a rewind takes one back.
    w.execute(
        "update steps set status=3, step_payload=? where idx=7",
        [&fx.run],
    )
    .expect("update");
    w.execute(
        "insert into steps(idx, step_type, status, step_payload) values (15, 14, 3, ?)",
        [&fx.user],
    )
    .expect("insert");
    w.execute("update steps set status=5 where idx=8", [])
        .expect("clear");
    let ch = conv.step_changes();
    let idxs: Vec<i64> = ch
        .iter()
        .map(|c| match c {
            StepChange::Step(s) => s.idx,
            StepChange::Gone(i) => *i,
        })
        .collect();
    let ok = idxs == [7, 8, 15]
        && matches!(&ch[0], StepChange::Step(s) if !s.busy)
        && ch[1] == StepChange::Gone(8)
        && matches!(&ch[2], StepChange::Step(s) if matches!(s.kind, StepKind::User { .. }));
    c.check(
        "follows: the finished step, the new one, the one taken back",
        ok,
        &ch,
    );
    let mch = mconv.changes();
    let mids: Vec<&str> = mch.iter().map(Change::id).collect();
    let ok = mids == ["7", "8", "15"]
        && mch[1] == Change::Gone("8".into())
        && mch[2].entry().is_some_and(|e| e.role() == "user")
        && mch[0].entry().is_some_and(|e| !e.busy);
    c.check("model follows too", ok, &mch);
    w.execute("delete from steps where idx=15", [])
        .expect("delete");
    c.equal(
        "follows: a step that's gone",
        conv.step_changes(),
        vec![StepChange::Gone(15)],
    );
    drop(w);
    c.check(
        "no file yet: nothing",
        Conversation::new(tmp.path().join("none.db"))
            .step_changes()
            .is_empty(),
        (),
    );
    c.check(
        "not a protobuf: no fields",
        agyconv::fields(b"\xff\xff\xff").is_empty(),
        (),
    );

    match std::env::var("AGY_CONV_DIR")
        .ok()
        .filter(|d| Path::new(d).is_dir())
    {
        Some(real) => read_real(&mut c, Path::new(&real)),
        None => c.skip("real conversations (set AGY_CONV_DIR)"),
    }
    c.done("test_agyconv");
}

/// Real conversations, on copies (agy's own files are never opened).
fn read_real(c: &mut Checks, dir: &Path) {
    let mut dbs: Vec<_> = std::fs::read_dir(dir)
        .expect("dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "db"))
        .collect();
    dbs.sort();
    for p in dbs {
        let copy = tempfile::tempdir().expect("tmp");
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        for e in std::fs::read_dir(dir).expect("dir").flatten() {
            if e.file_name().to_string_lossy().starts_with(&name) {
                std::fs::copy(e.path(), copy.path().join(e.file_name())).expect("copy");
            }
        }
        let short = &name[..name.len().min(8)];
        let at = copy.path().join(&name);
        let steps = agyconv::read_steps(&at);
        let unread: Vec<i64> = steps
            .iter()
            .filter(|s| matches!(s.kind, StepKind::Unknown { .. }))
            .map(|s| s.idx)
            .collect();
        c.check(
            &format!("real {short}: {} steps, all read", steps.len()),
            !steps.is_empty() && unread.is_empty(),
            &unread,
        );
        let tools: Vec<&ToolStep> = steps
            .iter()
            .filter_map(|s| {
                if let StepKind::Tool(t) = &s.kind {
                    Some(t.as_ref())
                } else {
                    None
                }
            })
            .collect();
        c.check(
            &format!("real {short}: every tool has something to show"),
            tools.iter().all(|t| {
                t.summary.as_deref().is_some_and(|s| !s.is_empty())
                    || t.command.is_some()
                    || !t.files.is_empty()
                    || !t.args.is_empty()
            }),
            (),
        );
        let entries = agyconv::read_all(&at);
        c.check(
            &format!("real {short}: as the model, every entry has a role"),
            entries.len() == steps.len(),
            (entries.len(), steps.len()),
        );
        let results: Vec<&Entry> = entries
            .iter()
            .filter(|e| e.role() == "toolResult")
            .collect();
        let shows = |e: &Entry| match &e.body {
            Body::ToolResult(r) => {
                !r.call.name.is_empty()
                    && (!r.call.target.is_empty()
                        || r.summary.is_some()
                        || !r.content.is_empty()
                        || r.command.is_some())
            }
            _ => false,
        };
        c.check(
            &format!("real {short}: every result names its tool and shows a line"),
            results.iter().all(|e| shows(e)),
            (),
        );
    }
}

/// Beyond the Python checks: the whole reading equals what the Python server read from the same
/// file, the messages a person sent, and that the file is only read.
#[test]
fn as_the_python_server_read_it_and_only_read() {
    let g = common::golden("agyconv.json");
    let fx = fixture();
    let mut c = Checks::default();
    let rows: Vec<(u64, u64, Vec<u8>)> = g["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| {
            (
                r[1].as_u64().unwrap_or(0),
                r[2].as_u64().unwrap_or(0),
                hex::decode(r[3].as_str().unwrap_or("")).expect("hex"),
            )
        })
        .collect();
    c.check(
        "the fixture is built byte for byte as the Python test builds it",
        rows == fx.rows,
        (),
    );
    let tmp = tempfile::tempdir().expect("tmp");
    let db = tmp.path().join("c.db");
    let w = write_db(&db, &rows);
    let steps = |changes: Vec<StepChange>| -> Value {
        Value::Array(
            changes
                .into_iter()
                .map(|c| match c {
                    StepChange::Step(s) => common::without_nulls(&json(&s)),
                    StepChange::Gone(i) => json!({"idx": i, "gone": true}),
                })
                .collect(),
        )
    };
    let golden_steps = |k: &str| common::without_nulls(&g[k]);
    let mut conv = Conversation::new(&db);
    c.equal(
        "steps (null and absent alike)",
        steps(conv.step_changes()),
        golden_steps("steps"),
    );
    c.equal(
        "the model",
        json(&agyconv::read_all(&db)),
        g["model"].clone(),
    );
    c.equal(
        "Show all: the step",
        common::without_nulls(&json(&agyconv::full_step(&db, 13))),
        golden_steps("full_step_13"),
    );
    c.equal(
        "Show all: the entry",
        json(&agyconv::full(&db, "13")),
        g["full_13"].clone(),
    );
    let mut mconv = Conversation::new(&db);
    mconv.changes();
    w.execute(
        "update steps set status=3, step_payload=? where idx=7",
        [hex::decode(g["run_hex"].as_str().unwrap_or("")).expect("hex")],
    )
    .expect("update");
    w.execute(
        "insert into steps(idx, step_type, status, step_payload) values (15, 14, 3, ?)",
        [hex::decode(g["user_hex"].as_str().unwrap_or("")).expect("hex")],
    )
    .expect("insert");
    w.execute("update steps set status=5 where idx=8", [])
        .expect("clear");
    c.equal(
        "steps after",
        steps(conv.step_changes()),
        golden_steps("steps_after"),
    );
    c.equal(
        "model after",
        json(&mconv.changes()),
        g["model_after"].clone(),
    );

    // Every message a person sent, those taken back too, with their times.
    let inputs = ConversationReader::user_inputs(&mut mconv);
    let at = Some(1796316458.0 + 5.0 / 1e9);
    let want = vec![
        UserInput {
            id: "0".into(),
            at,
            text: "Fix the build, please\nsecond line".into(),
        },
        UserInput {
            id: "12".into(),
            at,
            text: "a message taken back".into(),
        },
        UserInput {
            id: "15".into(),
            at,
            text: "Fix the build, please\nsecond line".into(),
        },
    ];
    c.equal("the messages a person sent", inputs, want);

    w.execute("delete from steps where idx=15", [])
        .expect("delete");
    c.equal(
        "steps deleted",
        steps(conv.step_changes()),
        golden_steps("steps_deleted"),
    );
    c.equal(
        "model deleted",
        json(&mconv.changes()),
        g["model_deleted"].clone(),
    );

    // Only read: a file in rollback-journal mode gets nothing written next to it, and its bytes
    // stay as they are.
    drop(w);
    let plain = tmp.path().join("plain.db");
    {
        let p = Connection::open(&plain).expect("db");
        p.execute(SCHEMA, []).expect("schema");
        p.execute(
            "insert into steps(idx, step_type, status, step_payload) values (0, 14, 3, ?)",
            [&fx.user],
        )
        .expect("insert");
    }
    let listing = |dir: &Path| {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let before = (listing(tmp.path()), std::fs::read(&plain).expect("bytes"));
    let mut pc = jardin_agents::AnyConversation::open(&plain, None);
    let ch = pc.changes();
    let _ = pc.full("0");
    let _ = pc.user_inputs();
    c.check("a plain file reads", ch.len() == 1, &ch);
    c.check(
        "and nothing is written",
        (listing(tmp.path()), std::fs::read(&plain).expect("bytes")) == before,
        listing(tmp.path()),
    );
    c.check(
        "an entry's kinds",
        ch[0].entry().is_some_and(
            |e| matches!(&e.body, Body::User { content } if matches!(&content[0], Block::Text(_))),
        ),
        (),
    );
    c.done("as the Python server read it");
}
