//! Reading agy's log and screen (`agylog`, `termstate`), ported from the Python server's
//! `tests/test_agylog.py`.
//!
//! Uses `tests/fixtures/agy-cli-1.5.21.log` (an excerpt of a real log, your text replaced) and
//! `agy-screens-1.5.21.json` (recorded screens). With `AGY_LOG_DIR` set to a folder of real agy
//! logs (an agy state folder's `antigravity-cli/log`) it also reads those, and checks that every
//! conversation it finds is on disk next to them.

mod common;

use std::collections::HashSet;

use common::{Checks, fixture};
use jardin_agents::termstate::{self, State};
use jardin_agents::{agylog, convmodel::UserInput};
use serde_json::Value;

fn lines(path: &std::path::Path) -> Vec<String> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(String::from)
        .collect()
}

fn screen(s: &str) -> Vec<&str> {
    s.split('\n').collect()
}

#[test]
fn agy_log_and_screens() {
    let mut c = Checks::default();
    let r = agylog::parse(lines(&fixture("agy-cli-1.5.21.log")), Some(2026), None);
    c.equal("log: version", r.version.as_deref(), Some("1.5.21"));
    c.equal(
        "log: the conversation",
        r.conversation.as_deref(),
        Some("ee5e5919-0742-4014-ae12-31ba13fdaad7"),
    );
    c.check(
        "log: signed in, with the account",
        r.signed_in == Some(true) && r.email.as_deref() == Some("user@example.com"),
        (r.signed_in, &r.email),
    );
    c.equal("log: inputs counted", r.inputs, 4);
    c.equal(
        "log: Go-quoted text read back",
        r.first_input.as_deref(),
        Some("message 1: fix the \"build\"\nsecond line å"),
    );
    c.equal(
        "log: a title from it",
        agylog::title_from(r.first_input.as_deref()).as_deref(),
        Some("message 1: fix the \"build\""),
    );
    c.check(
        "log: times",
        r.first_at.is_some() && r.last_at >= r.first_at,
        (r.first_at, r.last_at),
    );
    c.check(
        "log: errors kept (at most 20)",
        !r.errors.is_empty() && r.errors.len() <= 20,
        r.errors.len(),
    );
    c.equal(
        "log: Go escapes",
        agylog::unquote(r#""a\x41\u00e5\U0001F600""#),
        "aAå😀".to_string(),
    );

    // Beyond the Python checks: every input agy received, in order, for the human-input check.
    let seen: Vec<&str> = r.inputs_seen.iter().map(|s| s.text.as_str()).collect();
    c.equal(
        "log: every input seen, in order",
        seen,
        (1..=4)
            .map(|i| format!("message {i}: fix the \"build\"\nsecond line å"))
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str)
            .collect(),
    );
    c.check(
        "log: inputs seen with their times",
        r.inputs_seen.windows(2).all(|w| w[0].at <= w[1].at),
        &r.inputs_seen,
    );
    let half = lines(&fixture("agy-cli-1.5.21.log"));
    let (a, b) = half.split_at(half.len() / 2);
    let on = agylog::parse(b, Some(2026), Some(agylog::parse(a, Some(2026), None)));
    c.equal("log: read on from where it left off", on.clone(), r.clone());
    let json = serde_json::to_value(&r).expect("json");
    c.check(
        "log: serialized as the Python dict, plus inputs_seen",
        [
            "version",
            "conversation",
            "conversations",
            "inputs",
            "first_input",
            "last_input",
            "signed_in",
            "email",
            "errors",
            "last_at",
            "first_at",
            "inputs_seen",
        ]
        .iter()
        .all(|k| json.get(k).is_some()),
        &json,
    );
    let _: Option<UserInput> = None;

    match std::env::var("AGY_LOG_DIR")
        .ok()
        .filter(|d| std::path::Path::new(d).is_dir())
    {
        Some(real) => {
            let dir = std::path::Path::new(&real);
            let convs: HashSet<String> = std::fs::read_dir(dir.join("../conversations"))
                .map(|rd| {
                    rd.flatten()
                        .filter_map(|e| {
                            e.file_name()
                                .to_string_lossy()
                                .strip_suffix(".db")
                                .map(String::from)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut logs: Vec<_> = std::fs::read_dir(dir)
                .expect("log dir")
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "log"))
                .collect();
            logs.sort();
            for f in logs {
                let rr = agylog::parse(lines(&f), Some(2026), None);
                let name = f
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                c.check(
                    &format!("real log {name}: its conversations are on disk"),
                    rr.conversations.iter().all(|x| convs.contains(x)),
                    &rr.conversations,
                );
            }
        }
        None => c.skip("real logs (set AGY_LOG_DIR)"),
    }

    let screens: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("agy-screens-1.5.21.json")).expect("screens"),
    )
    .expect("json");
    let cases = screens["cases"].as_array().expect("cases");
    let state_name = |s: State| {
        serde_json::to_value(s)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    };
    let bad: Vec<(String, String, String)> = cases
        .iter()
        .filter_map(|k| {
            let got =
                state_name(termstate::read(&screen(k["screen"].as_str().unwrap_or(""))).state);
            let want = k["state"].as_str().unwrap_or("").to_string();
            (got != want).then(|| (k["from"].as_str().unwrap_or("").to_string(), want, got))
        })
        .collect();
    c.check(
        &format!("screens: {} recorded screens read as expected", cases.len()),
        bad.is_empty(),
        &bad,
    );
    let states: HashSet<&str> = cases.iter().filter_map(|k| k["state"].as_str()).collect();
    c.check(
        "screens: every state is covered",
        ["signin", "trust", "choice", "working", "idle"]
            .iter()
            .all(|s| states.contains(s)),
        &states,
    );
    let working = cases
        .iter()
        .find(|k| k["state"] == "working")
        .expect("a working screen");
    let w = termstate::read(&screen(working["screen"].as_str().unwrap_or("")));
    c.check(
        "screens: retry detail",
        w.detail.as_deref().unwrap_or("").contains("try 4 of 9"),
        &w,
    );
    let trust = cases
        .iter()
        .find(|k| k["state"] == "trust")
        .expect("a trust screen");
    let tr = termstate::read(&screen(trust["screen"].as_str().unwrap_or("")));
    let ch = tr.choice.clone().unwrap_or_else(|| termstate::Choice {
        question: None,
        options: vec![],
        selected: 99,
    });
    c.check(
        "screens: the trust question, its options and the highlighted one",
        ch.question.as_deref() == Some("Do you trust the contents of this project?")
            && ch.options == ["Yes, I trust this folder", "No, exit"]
            && ch.selected == 0,
        &tr,
    );
    let cfg: Vec<_> = cases
        .iter()
        .filter(|k| k["detail"].as_str().unwrap_or("").contains("settings"))
        .map(|k| termstate::read(&screen(k["screen"].as_str().unwrap_or(""))))
        .collect();
    c.check(
        "screens: no options read from /config (it's answered in the terminal)",
        !cfg.is_empty() && cfg.iter().all(|r| r.choice.is_none()),
        cfg.first(),
    );
    let ask = "  Run this command?\n\n  ls -la\n\n  1. Allow once\n> 2. Allow for this conversation\n  3. Deny\n\n  ↑/↓ Navigate · enter Select";
    let r = termstate::read(&screen(ask));
    let ch = r.choice.clone();
    c.check(
        "screens: a permission question",
        r.state == State::Choice
            && ch.as_ref().is_some_and(|ch| {
                ch.question.as_deref() == Some("Run this command?")
                    && ch.options == ["1. Allow once", "2. Allow for this conversation", "3. Deny"]
                    && ch.selected == 1
            }),
        &r,
    );
    let two = ask.replace("  3. Deny", "> 3. Deny");
    let out_of_line = ask.replace("  3. Deny", "      more about option 2");
    for (name, s) in [
        ("two marked lines", two.as_str()),
        ("lines out of line", out_of_line.as_str()),
        (
            "one option",
            "  Sure?\n\n> Yes\n\n  ↑/↓ Navigate · enter Select",
        ),
    ] {
        let r = termstate::read(&screen(s));
        c.check(
            &format!("screens: no options when they don't read unambiguously ({name})"),
            r.choice.is_none(),
            &r,
        );
    }

    c.done("test_agylog");
}

/// What the Python server read from the same screens and log, exactly.
#[test]
fn as_the_python_server_read_them() {
    let g = common::golden("agylog-termstate.json");
    let mut c = Checks::default();
    let fixture_screens: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("agy-screens-1.5.21.json")).expect("screens"),
    )
    .expect("json");
    let cases = fixture_screens["cases"].as_array().expect("cases");
    let want = g["fixture_screens"].as_array().expect("fixture screens");
    c.equal("as many recorded screens", cases.len(), want.len());
    for (i, (k, want)) in cases.iter().zip(want).enumerate() {
        let got =
            serde_json::to_value(termstate::read(&screen(k["screen"].as_str().unwrap_or(""))))
                .expect("json");
        c.equal(&format!("recorded screen {i}"), got, want.clone());
    }
    for (i, k) in g["more_screens"]
        .as_array()
        .expect("more screens")
        .iter()
        .enumerate()
    {
        let got =
            serde_json::to_value(termstate::read(&screen(k["screen"].as_str().unwrap_or(""))))
                .expect("json");
        c.equal(&format!("screen {i}"), got, k["expected"].clone());
    }
    // The times are local (glog writes local time), so they're left out here.
    let r = agylog::parse(lines(&fixture("agy-cli-1.5.21.log")), Some(2026), None);
    let mut got = serde_json::to_value(&r).expect("json");
    let obj = got.as_object_mut().expect("object");
    obj.remove("first_at");
    obj.remove("last_at");
    obj.remove("inputs_seen");
    let errors: Vec<Value> = r
        .errors
        .iter()
        .map(|e| Value::String(e.text.clone()))
        .collect();
    obj.insert("errors".into(), Value::Array(errors));
    c.equal("the log", got, g["log"].clone());
    for k in g["unquote"].as_array().expect("unquote") {
        let go = k["go"].as_str().unwrap_or("");
        // Two deliberate differences: an escaped backslash before "x41" is that backslash, and
        // Go's \a and \v are read (the Python server misread the first and gave up on the others).
        let want = match go {
            r#""\\x41""# => r"\x41".to_string(),
            r#""\a\v""# => "\u{7}\u{b}".to_string(),
            _ => k["expected"].as_str().unwrap_or("").to_string(),
        };
        c.equal(&format!("unquote {go}"), agylog::unquote(go), want);
    }
    for k in g["titles"].as_array().expect("titles") {
        let text = k["text"].as_str();
        c.equal(
            &format!("title of {text:?}"),
            agylog::title_from(text),
            k["expected"].as_str().map(String::from),
        );
    }
    c.done("as the Python server read them");
}
