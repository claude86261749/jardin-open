//! Reading pi's session file as the chat view's model (`piconv`), ported from the Python
//! server's `tests/test_piconv.py`.
//!
//! Writes a session file as pi 1.10 writes them (session-format.md, version 3; the text made
//! up), follows it as pi appends, branches and rewrites it, with the live file of `pi_live.ts`
//! on top. With `PI_CONV_DIR` set to a folder of real sessions (a pi state folder's
//! `sessions/--<path>--/`) it also reads those, on copies.

mod common;

use std::io::Write;
use std::path::Path;

use common::Checks;
use jardin_agents::convmodel::{self, Change};
use jardin_agents::piconv::{self, Conversation};
use jardin_agents::{ConversationReader, UserInput};
use serde_json::{Map, Value, json};

const MS: u64 = 1796216335000;

fn ts(n: u32) -> String {
    format!("2026-12-02T12:58:4{n}.000Z")
}

/// Entries, each with the last one as its parent unless told otherwise.
struct Lines {
    parent: Option<String>,
}

impl Lines {
    fn entry(&mut self, id: &str, typ: &str, parent: Option<Option<&str>>, kw: Value) -> Value {
        let p = match parent {
            Some(p) => p.map(String::from),
            None => self.parent.clone(),
        };
        self.parent = Some(id.to_string());
        let mut e = json!({"type": typ, "id": id, "parentId": p, "timestamp": ts(1)});
        if let (Some(o), Value::Object(kw)) = (e.as_object_mut(), kw) {
            o.extend(kw);
        }
        e
    }

    fn msg(&mut self, id: &str, role: &str, parent: Option<Option<&str>>, m: Value) -> Value {
        let mut message = json!({"role": role, "timestamp": MS});
        if let (Some(o), Value::Object(m)) = (message.as_object_mut(), m) {
            o.extend(m);
        }
        self.entry(id, "message", parent, json!({ "message": message }))
    }
}

fn usage() -> Value {
    json!({"input": 4, "output": 250, "cacheRead": 2352, "cacheWrite": 84, "totalTokens": 2690, "cost": {"total": 0.0111}})
}

fn lines(l: &mut Lines) -> Vec<Value> {
    let big = "y".repeat(convmodel::CUT + 7);
    vec![
        json!({"type": "session", "version": 3, "id": "01a236d5-fdde", "timestamp": ts(0), "cwd": "/work"}),
        l.entry("a1", "model_change", Some(None), json!({"provider": "anthropic", "modelId": "claude-opus-5-5"})),
        l.entry("a2", "thinking_level_change", None, json!({"thinkingLevel": "medium"})),
        l.msg("s1", "system", None, json!({"content": "", "sections": {"preamble": "You are pi"}})),
        l.msg("u1", "user", None, json!({"content": [{"type": "text", "text": "Fix the build\nplease"}]})),
        l.msg("r1", "assistant", None, json!({"content": [
            {"type": "thinking", "thinking": "Looking at the build", "thinkingSignature": "sig"},
            {"type": "text", "text": "I'll run the tests."},
            {"type": "toolCall", "id": "call_1", "name": "bash", "arguments": {"command": "make test", "timeout": 20}}],
            "api": "anthropic-messages", "provider": "anthropic", "model": "claude-opus-5-5", "usage": usage(), "stopReason": "toolUse"})),
        l.msg("t1", "toolResult", None, json!({"toolCallId": "call_1", "toolName": "bash", "isError": true,
            "content": [{"type": "text", "text": "FAIL: test_x\n\n\nCommand exited with code 2"}]})),
        l.msg("r2", "assistant", None, json!({"content": [
            {"type": "toolCall", "id": "call_2", "name": "edit", "arguments": {"path": "/work/build.sh", "edits": [{"oldText": "old line", "newText": "new line"}]}},
            {"type": "toolCall", "id": "call_3", "name": "read", "arguments": {"path": "/work/shot.png"}},
            {"type": "toolCall", "id": "call_4", "name": "write", "arguments": {"path": "/work/big.txt", "content": big}}],
            "provider": "anthropic", "model": "claude-opus-5-5", "usage": usage(), "stopReason": "toolUse"})),
        l.msg("t2", "toolResult", None, json!({"toolCallId": "call_2", "toolName": "edit", "isError": false,
            "content": [{"type": "text", "text": "Successfully replaced 1 block in /work/build.sh."}],
            "details": {"diff": "    ...\n-3 old line\n+3 new line", "firstChangedLine": 3}})),
        l.msg("t3", "toolResult", None, json!({"toolCallId": "call_3", "toolName": "read", "isError": false,
            "content": [{"type": "text", "text": "Read image file [image/png]"}, {"type": "image", "mimeType": "image/png", "data": "QUJD".repeat(100)}]})),
        l.msg("t4", "toolResult", None, json!({"toolCallId": "call_4", "toolName": "write", "isError": false, "content": [{"type": "text", "text": "Wrote 12007 bytes"}]})),
        json!({"type": "usage", "id": "g1", "parentId": "t4", "timestamp": ts(2), "kind": "cache_warm", "usage": usage()}),
        l.msg("r3", "assistant", Some(Some("t4")), json!({"content": [{"type": "text", "text": "Done: the build **passes** now."}],
            "provider": "anthropic", "model": "claude-opus-5-5", "usage": usage(), "stopReason": "stop"})),
        l.msg("b1", "bashExecution", None, json!({"command": "ls", "output": "a\nb\n", "exitCode": 0, "cancelled": false, "truncated": false})),
        l.entry("x1", "custom_message", None, json!({"customType": "my-ext", "content": "Shown to you", "display": true})),
        l.entry("x2", "custom_message", None, json!({"customType": "my-ext", "content": "Hidden", "display": false})),
        l.entry("x3", "custom", None, json!({"customType": "state", "data": {"n": 1}})),
        l.entry("c1", "compaction", None, json!({"summary": "## Goal\nFix the build", "firstKeptEntryId": "r3", "tokensBefore": 50000})),
        l.entry("i1", "session_info", None, json!({"name": "Fix the build"})),
        l.msg("e1", "assistant", None, json!({"content": [], "provider": "anthropic", "model": "claude-opus-5-5", "usage": usage(), "stopReason": "error",
            "errorMessage": "Connection error.: getaddrinfo EAI_AGAIN api.anthropic.com"})),
        l.entry("k1", "context_edit", None, json!({"targetId": "t1", "replacement": null})),
    ]
}

fn write(path: &Path, lines: &[Value], append: bool) {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(path)
        .expect("open");
    for l in lines {
        writeln!(f, "{l}").expect("write");
    }
}

fn append_text(path: &Path, text: &str) {
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open");
    f.write_all(text.as_bytes()).expect("write");
}

/// Changes as JSON, by id (and their ids in order).
fn by_id(ch: &[Change]) -> (Vec<String>, Map<String, Value>) {
    (
        ch.iter().map(|c| c.id().to_string()).collect(),
        ch.iter()
            .map(|c| (c.id().to_string(), c.to_json()))
            .collect(),
    )
}

#[test]
fn history_pages_follow_parents_across_blocks_and_ignore_partial_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.jsonl");
    let message = |id: &str, parent: Option<&str>, text: &str| {
        json!({
            "type":"message", "id":id, "parentId":parent, "message":{"role":"user","content":text}
        })
    };
    write(
        &path,
        &[
            message("root", None, "first"),
            message("abandoned", Some("root"), "not on this branch"),
            message("large", Some("root"), &"x".repeat(150_000)),
            json!({"type":"session_info", "id":"info", "parentId":"large", "name":"testing"}),
            message("end", Some("info"), "last"),
        ],
        false,
    );
    append_text(&path, "{\"type\":");
    let page = |before: Option<&str>| Conversation::new(&path, None).page(before, 2).unwrap();
    let (tail, cursor) = page(None);
    assert_eq!(
        tail.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        ["large", "end"]
    );
    assert!(tail[0].cut.is_some());
    let (head, next) = page(Some(&cursor.unwrap()));
    assert_eq!(head.len(), 1);
    assert_eq!(head[0].id, "root");
    assert!(next.is_none());
    assert!(head[0].seq < tail[0].seq);
}

#[test]
fn pi_session_file() {
    let mut c = Checks::default();
    let tmp = tempfile::tempdir().expect("tmp");
    let name = "2026-12-02T12-58-43-551Z_01a236d5-fdde.jsonl";
    let f = tmp.path().join(name);
    let live = tmp.path().join("live.json");
    let mut l = Lines { parent: None };
    let all = lines(&mut l);
    write(&f, &all, false);
    let mut conv = Conversation::new(&f, Some(live.clone()));
    let ch = conv.changes();
    let (ids, by) = by_id(&ch);
    c.equal(
        "shown: everything but the prompt, usage, hidden and state entries",
        ids.clone(),
        [
            "a1", "a2", "u1", "r1", "t1", "r2", "t2", "t3", "t4", "r3", "b1", "x1", "c1", "e1",
        ]
        .map(String::from)
        .to_vec(),
    );
    let seqs: Vec<i64> = by
        .values()
        .map(|e| e["seq"].as_i64().unwrap_or(0))
        .collect();
    let seqs_in_order: Vec<i64> = ids
        .iter()
        .map(|i| by[i]["seq"].as_i64().unwrap_or(0))
        .collect();
    let mut sorted = seqs.clone();
    sorted.sort();
    c.equal("in the file's order", seqs_in_order, sorted);
    c.check(
        "the model, as a notice",
        by["a1"]["role"] == "notice"
            && by["a1"]["what"] == "model"
            && by["a1"]["text"] == "anthropic/claude-opus-5-5",
        &by["a1"],
    );
    c.check(
        "your message",
        by["u1"]["role"] == "user"
            && by["u1"]["content"] == json!([{"type": "text", "text": "Fix the build\nplease"}])
            && by["u1"]["at"].as_f64() == Some(MS as f64 / 1000.0),
        &by["u1"],
    );
    let r1 = &by["r1"];
    let kinds = |e: &Value| -> Vec<String> {
        e["content"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|b| b["type"].as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    c.check(
        "a reply: thinking, text and a call, in order",
        kinds(r1) == ["thinking", "text", "toolCall"]
            && r1["content"][0]["text"] == "Looking at the build"
            && r1["content"][0].get("thinkingSignature").is_none(),
        &r1["content"],
    );
    c.check(
        "a reply: who and how much",
        r1["model"] == "claude-opus-5-5"
            && r1["provider"] == "anthropic"
            && r1["stopReason"] == "toolUse"
            && r1["usage"]["output"] == 250
            && r1["usage"]["cost"] == 0.0111,
        r1,
    );
    c.equal(
        "a call: its kind and line",
        r1["content"][2].clone(),
        json!({"type": "toolCall", "id": "call_1", "name": "bash", "tool": "bash", "arguments": {"command": "make test", "timeout": 20}, "target": "make test"}),
    );
    let t1 = &by["t1"];
    c.check(
        "a command: exit code out of the output",
        t1["role"] == "toolResult"
            && t1["toolCallId"] == "call_1"
            && t1["isError"] == true
            && t1["command"] == json!({"command": "make test", "cwd": null, "exit": 2, "output": "FAIL: test_x", "background": false}),
        &t1["command"],
    );
    c.check(
        "a command: its call along",
        t1["call"]["target"] == "make test" && t1["verb"] == "Ran",
        t1,
    );
    let t2 = &by["t2"];
    c.check(
        "an edit: file, old and new, pi's diff",
        t2["tool"] == "edit"
            && t2["files"] == json!(["/work/build.sh"])
            && t2["edits"] == json!([{"old": "old line", "new": "new line"}])
            && t2["diff"].as_str().unwrap_or("").ends_with("+3 new line")
            && t2["isError"] == false,
        t2,
    );
    let t3 = &by["t3"];
    c.check(
        "an image a tool read: its size, not its data",
        kinds(t3) == ["text", "image"]
            && t3["content"][1] == json!({"type": "image", "mime": "image/png", "bytes": 300}),
        &t3["content"],
    );
    let t4 = &by["t4"];
    let written = t4["written"].as_str().unwrap_or("").chars().count();
    c.check(
        "a long file written: cut, and says by how much",
        written == convmodel::CUT && t4["cut"] == 7,
        (written, &t4["cut"]),
    );
    c.check(
        "a call's long argument is cut in the reply too",
        by["r2"]["content"][2]["arguments"]["content"]
            .as_str()
            .unwrap_or("")
            .chars()
            .count()
            == convmodel::CUT
            && by["r2"]["cut"] == 7,
        &by["r2"]["cut"],
    );
    let full = conv.full("t4").map(|e| e.to_json()).unwrap_or_default();
    c.check(
        "Show all: in full",
        full["written"].as_str().unwrap_or("").chars().count() == convmodel::CUT + 7
            && full.get("cut").is_none(),
        full.get("cut"),
    );
    let full3 = conv.full("t3").map(|e| e.to_json()).unwrap_or_default();
    c.equal(
        "Show all: the image's data",
        full3["content"][1]["data"].clone(),
        json!("QUJD".repeat(100)),
    );
    c.check(
        "a command you ran in pi",
        by["b1"]["role"] == "toolResult"
            && by["b1"]["verb"] == "You ran"
            && by["b1"]["command"]["exit"] == 0,
        &by["b1"],
    );
    c.check(
        "an extension's message",
        by["x1"]["role"] == "notice" && by["x1"]["text"] == "Shown to you",
        &by["x1"],
    );
    c.check(
        "a compaction",
        by["c1"]["role"] == "compaction"
            && by["c1"]["kind"] == "compaction"
            && by["c1"]["tokensBefore"] == 50000,
        &by["c1"],
    );
    c.check(
        "an error reply",
        by["e1"]["stopReason"] == "error"
            && by["e1"]["error"]
                .as_str()
                .unwrap_or("")
                .contains("EAI_AGAIN"),
        &by["e1"],
    );
    c.check(
        "the conversation's name",
        conv.name() == Some("Fix the build")
            && piconv::title(&f).as_deref() == Some("Fix the build"),
        conv.name(),
    );
    c.check(
        "nothing changed: nothing new",
        conv.changes().is_empty(),
        (),
    );

    // pi goes on: a half-written line waits, then comes.
    let line = l
        .msg("u2", "user", None, json!({"content": "And the docs"}))
        .to_string();
    append_text(&f, &line[..20]);
    c.check(
        "a line pi is still writing waits",
        conv.changes().is_empty(),
        (),
    );
    append_text(&f, &format!("{}\n", &line[20..]));
    let ch = conv.changes();
    let (ids, by2) = by_id(&ch);
    c.check(
        "then it comes",
        ids == ["u2"] && by2["u2"]["content"][0]["text"] == "And the docs",
        &ch,
    );

    // A reply streams in (the live file), then a tool runs, then both are in the file.
    let live_doc = |v: Value| std::fs::write(&live, v.to_string()).expect("live");
    live_doc(
        json!({"v": 1, "sessionFile": format!("/home/pi/.pi/sessions/{name}"), "state": "working",
        "message": {"role": "assistant", "content": [{"type": "thinking", "thinking": "Hmm"}], "stopReason": "pending"}}),
    );
    let ch = conv.changes();
    let j: Vec<Value> = ch.iter().map(Change::to_json).collect();
    c.check(
        "streaming: the reply so far, busy, after the rest",
        j.len() == 1
            && j[0]["id"] == "live:reply"
            && j[0]["busy"] == true
            && j[0]["content"] == json!([{"type": "thinking", "text": "Hmm"}])
            && j[0]["stopReason"].is_null()
            && j[0]["seq"].as_i64() > by["e1"]["seq"].as_i64(),
        &j,
    );
    live_doc(json!({"v": 1, "sessionFile": name, "state": "working",
        "message": {"role": "assistant", "content": [{"type": "thinking", "thinking": "Hmm, the docs"}, {"type": "text", "text": "Let me"}]}}));
    let j: Vec<Value> = conv.changes().iter().map(Change::to_json).collect();
    c.check(
        "streaming: it grows",
        j.len() == 1 && j[0]["content"][1] == json!({"type": "text", "text": "Let me"}),
        &j,
    );
    let r4 = l.msg("r4", "assistant", None, json!({"content": [{"type": "toolCall", "id": "call_5", "name": "bash", "arguments": {"command": "make docs"}}],
        "provider": "anthropic", "model": "claude-opus-5-5", "usage": usage(), "stopReason": "toolUse"}));
    write(&f, &[r4], true);
    live_doc(
        json!({"v": 1, "sessionFile": name, "state": "working", "message": null,
        "tools": [{"id": "call_5", "name": "bash", "arguments": {"command": "make docs"}, "output": "building…"}]}),
    );
    let (_, ch) = by_id(&conv.changes());
    c.check(
        "the reply in the file replaces the live one",
        ch.contains_key("r4")
            && ch.get("live:reply") == Some(&json!({"id": "live:reply", "gone": true})),
        &ch,
    );
    let lt = ch.get("live:tool:call_5").cloned().unwrap_or_default();
    c.check(
        "a command running: busy, its output so far, its call",
        lt["busy"] == true
            && lt["command"]["output"] == "building…"
            && lt["command"]["exit"].is_null()
            && lt["call"]["target"] == "make docs",
        &lt,
    );
    let t5 = l.msg("t5", "toolResult", None, json!({"toolCallId": "call_5", "toolName": "bash", "isError": false, "content": [{"type": "text", "text": "ok"}]}));
    write(&f, &[t5], true);
    let (_, ch) = by_id(&conv.changes());
    c.check(
        "its result in the file: the running one goes",
        ch.get("live:tool:call_5") == Some(&json!({"id": "live:tool:call_5", "gone": true}))
            && ch["t5"]["command"]["exit"] == 0,
        &ch,
    );
    live_doc(json!({"v": 1, "sessionFile": name, "state": "idle"}));
    c.check("idle: nothing live", conv.changes().is_empty(), ());
    live_doc(
        json!({"v": 1, "sessionFile": "another.jsonl", "state": "working",
        "message": {"role": "assistant", "content": [{"type": "text", "text": "elsewhere"}]}}),
    );
    c.check(
        "live about another conversation: not shown here",
        conv.changes().is_empty(),
        (),
    );

    // /tree: pi goes on from an earlier entry, so the entries after it leave the path shown.
    let u3 = l.msg(
        "u3",
        "user",
        Some(Some("r3")),
        json!({"content": "Instead: only the docs"}),
    );
    write(&f, &[u3], true);
    let (_, ch) = by_id(&conv.changes());
    let mut gone: Vec<&String> = ch
        .iter()
        .filter(|(_, e)| e.get("gone").is_some())
        .map(|(i, _)| i)
        .collect();
    gone.sort();
    let mut want = vec!["b1", "x1", "c1", "e1", "u2", "r4", "t5"];
    want.sort();
    c.check(
        "a branch: what's no longer on the path goes, the new one comes",
        gone.iter().map(|s| s.as_str()).collect::<Vec<_>>() == want && ch["u3"]["role"] == "user",
        (&gone, ch.keys().collect::<Vec<_>>()),
    );

    // pi rewrote the file (another, shorter one in its place): read again from the start.
    std::fs::remove_file(&f).expect("unlink");
    write(&f, &all[..5], false);
    let (_, ch) = by_id(&conv.changes());
    let mut shown: Vec<&String> = ch
        .iter()
        .filter(|(_, e)| e.get("gone").is_none())
        .map(|(i, _)| i)
        .collect();
    shown.sort();
    c.check(
        "rewritten: read again",
        shown == ["a1", "a2", "u1"]
            && ["r1", "u3"]
                .iter()
                .all(|i| ch.get(*i).is_some_and(|e| e.get("gone").is_some())),
        ch.keys().collect::<Vec<_>>(),
    );

    c.check(
        "no file yet: nothing",
        Conversation::new(tmp.path().join("none.jsonl"), None)
            .changes()
            .is_empty(),
        (),
    );
    let old = tmp.path().join("old.jsonl");
    std::fs::write(&old, "").expect("old");
    std::fs::File::options()
        .write(true)
        .open(&old)
        .expect("old")
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
        .expect("mtime");
    c.equal(
        "the newest conversation in a folder",
        piconv::newest(tmp.path()),
        Some(f.clone()),
    );

    match std::env::var("PI_CONV_DIR")
        .ok()
        .filter(|d| Path::new(d).is_dir())
    {
        Some(real) => read_real(&mut c, Path::new(&real)),
        None => c.skip("real conversations (set PI_CONV_DIR)"),
    }
    c.done("test_piconv");
}

/// Real sessions, on copies.
fn read_real(c: &mut Checks, dir: &Path) {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    files.sort();
    for p in files {
        let copy = tempfile::tempdir().expect("tmp");
        let at = copy.path().join(p.file_name().unwrap_or_default());
        std::fs::copy(&p, &at).expect("copy");
        let mut conv = Conversation::new(&at, None);
        let entries: Vec<Value> = conv.changes().iter().map(Change::to_json).collect();
        let name: String = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .take(24)
            .collect();
        let unknown: Vec<&Value> = entries
            .iter()
            .filter(|e| e["role"] == "notice" && e["what"] == "unknown")
            .map(|e| &e["id"])
            .collect();
        c.check(
            &format!("real {name}: {} entries, all read", entries.len()),
            !entries.is_empty() && unknown.is_empty(),
            &unknown,
        );
        let results: Vec<&Value> = entries
            .iter()
            .filter(|e| e["role"] == "toolResult" && e["toolName"] != "!")
            .collect();
        c.check(
            &format!("real {name}: every result has its call"),
            results.iter().all(|e| e["call"]["id"] == e["toolCallId"]),
            (),
        );
        c.check(
            &format!("real {name}: every command has an exit code"),
            results
                .iter()
                .filter(|e| e.get("command").is_some())
                .all(|e| !e["command"]["exit"].is_null()),
            (),
        );
        c.check(
            &format!("real {name}: nothing changed, nothing new"),
            conv.changes().is_empty(),
            (),
        );
    }
}

/// Beyond the Python checks: the same operations give exactly what the Python server gave
/// (`tests/golden/piconv.json`, recorded from it), and the messages a person sent.
#[test]
fn as_the_python_server_read_it() {
    let g = common::golden("piconv.json");
    let tmp = tempfile::tempdir().expect("tmp");
    let f = tmp.path().join(g["file"].as_str().expect("file"));
    let live = tmp.path().join("live.json");
    let mut conv = Conversation::new(&f, Some(live.clone()));
    let mut c = Checks::default();
    for (i, op) in g["ops"].as_array().expect("ops").iter().enumerate() {
        let text = op["text"].as_str().unwrap_or("");
        let what = op["op"].as_str().unwrap_or("");
        match what {
            "write" => std::fs::write(&f, text).expect("write"),
            "append" => append_text(&f, text),
            "live" => std::fs::write(&live, text).expect("live"),
            "unlink" => std::fs::remove_file(&f).expect("unlink"),
            "changes" => c.equal(
                &format!("op {i}: changes"),
                Value::Array(conv.changes().iter().map(Change::to_json).collect()),
                op["expected"].clone(),
            ),
            "full" => {
                let id = op["id"].as_str().unwrap_or("");
                c.equal(
                    &format!("op {i}: full {id}"),
                    conv.full(id).map(|e| e.to_json()).unwrap_or(Value::Null),
                    op["expected"].clone(),
                );
            }
            "title" => c.equal(
                &format!("op {i}: title"),
                conv.title().map(Value::String).unwrap_or(Value::Null),
                op["expected"].clone(),
            ),
            other => panic!("unknown op {other}"),
        }
    }
    // Every user message in the file, of every branch, in order, with its time.
    let inputs = ConversationReader::user_inputs(&mut conv);
    let texts: Vec<(&str, &str)> = inputs
        .iter()
        .map(|u: &UserInput| (u.id.as_str(), u.text.as_str()))
        .collect();
    c.equal(
        "the messages a person sent",
        texts,
        vec![
            ("u1", "Fix the build\nplease"),
            ("o10", "  \n  \nreal first line\nsecond"),
        ],
    );
    c.check(
        "with their times",
        inputs
            .iter()
            .all(|u| u.at == Some(MS as f64 / 1000.0) || u.at.is_none()),
        &inputs,
    );
    c.done("as the Python server read it");
}
