//! pi itself, with the chat view's extension (`agents/pi_live.ts`), against a fake model;
//! ported from the Python server's `tests/test_pi_live.py`.
//!
//! ```text
//! JARDIN_PI=/path/to/pi cargo test -p jardin-agents --test test_pi_live -- --nocapture
//! ```
//!
//! A local endpoint speaking OpenAI's chat completions streams a reply slowly (reasoning,
//! text, a bash call), then a last answer; pi runs one prompt against it (`pi -p`) with the
//! extension. While it runs, the extension's live file must show the reply growing and the
//! command running; afterwards pi's own session file must read (`piconv`) as the same
//! conversation, nothing live left. No network, no account: pi's state is a temporary folder.
//! Skipped (and says so) without `JARDIN_PI`; `nix build .#pi-cli` of the original project
//! gives one.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Checks, root};
use jardin_agents::convmodel::Change;
use jardin_agents::piconv::Conversation;
use serde_json::{Value, json};

/// The fake model's requests, as received.
type Requests = Arc<Mutex<Vec<Value>>>;

/// Serves OpenAI-style streamed chat completions on 127.0.0.1: the first answer reasons, says a
/// few words and calls bash, slowly; the one after the command's result is a last answer.
fn fake_model(requests: Requests) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let requests = requests.clone();
            std::thread::spawn(move || {
                let _ = answer(stream, &requests);
            });
        }
    });
    port
}

fn answer(stream: TcpStream, requests: &Requests) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut out = stream;
    if !request_line.starts_with("POST") {
        return out.write_all(
            b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        );
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let body: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    let first = !body["messages"]
        .as_array()
        .is_some_and(|m| m.iter().any(|m| m["role"] == "tool"));
    requests.lock().expect("lock").push(body);
    out.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
    )?;
    let mut chunk = |delta: Value, finish: Value| -> std::io::Result<()> {
        let d = json!({"id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "fake-1",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        out.write_all(format!("data: {d}\n\n").as_bytes())?;
        out.flush()
    };
    if first {
        for w in "Thinking about how to say hello slowly".split(' ') {
            chunk(json!({"reasoning_content": format!("{w} ")}), Value::Null)?;
            std::thread::sleep(Duration::from_millis(120));
        }
        for w in "I will run a command.".split(' ') {
            chunk(json!({"content": format!("{w} ")}), Value::Null)?;
            std::thread::sleep(Duration::from_millis(120));
        }
        let args = json!({"command": "echo one; sleep 1.5; echo two"}).to_string();
        chunk(
            json!({"tool_calls": [{"index": 0, "id": "call_a", "type": "function", "function": {"name": "bash", "arguments": args}}]}),
            Value::Null,
        )?;
        chunk(json!({}), json!("tool_calls"))?;
    } else {
        chunk(
            json!({"content": "Done: it printed one and two."}),
            Value::Null,
        )?;
        chunk(json!({}), json!("stop"))?;
    }
    out.write_all(b"data: [DONE]\n\n")?;
    out.flush()
}

/// Every `.jsonl` file under a folder.
fn jsonl_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                out.push(p);
            }
        }
    }
    out
}

fn kinds(m: &Value) -> Vec<String> {
    m["content"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|b| b["type"].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn pi_with_the_live_extension() {
    let Some(pi) = std::env::var_os("JARDIN_PI").filter(|p| Path::new(p).is_file()) else {
        println!(
            "SKIP pi isn't here: set JARDIN_PI to a pi binary (e.g. from `nix build .#pi-cli` of the original project)"
        );
        return;
    };
    let mut c = Checks::default();
    let requests: Requests = Arc::default();
    let port = fake_model(requests.clone());
    let tmp = tempfile::tempdir().expect("tmp");
    let (agent, sessions, work) = (
        tmp.path().join("agent"),
        tmp.path().join("sessions"),
        tmp.path().join("work"),
    );
    for d in [&agent, &sessions, &work] {
        std::fs::create_dir(d).expect("mkdir");
    }
    let models = json!({"providers": {"fake": {"baseUrl": format!("http://127.0.0.1:{port}/v1"), "api": "openai-completions", "apiKey": "x",
        "models": [{"id": "fake-1", "reasoning": true, "input": ["text"]}]}}});
    std::fs::write(agent.join("models.json"), models.to_string()).expect("models");
    let live = tmp.path().join("live.json");
    let sock = tmp.path().join("jardin.sock");
    let listener = UnixListener::bind(&sock).expect("socket");
    let pings = Arc::new(AtomicUsize::new(0));
    let pings2 = pings.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
            }
            pings2.fetch_add(1, Ordering::Relaxed);
            let mut out = stream;
            let _ = out.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-length: 11\r\nconnection: close\r\n\r\n{\"ok\":true}",
            );
        }
    });
    let extension = root().join("agents/pi_live.ts");
    let mut child = Command::new(&pi)
        .args(["-p", "--model", "fake/fake-1", "--thinking", "low", "-e"])
        .arg(&extension)
        .arg("Say hello")
        .current_dir(&work)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", tmp.path())
        .env("PI_CODING_AGENT_DIR", &agent)
        .env("PI_CODING_AGENT_SESSION_DIR", &sessions)
        .env("PI_OFFLINE", "1")
        .env("JARDIN_PI_LIVE", &live)
        .env("JARDIN_SOCK", &sock)
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("pi starts");
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut r) = r {
                let _ = r.read_to_string(&mut s);
            }
            s
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let mut seen: Vec<Value> = Vec::new();
    let started = Instant::now();
    let look = |seen: &mut Vec<Value>| {
        if let Some(d) = std::fs::read(&live)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        {
            if seen.last() != Some(&d) {
                seen.push(d);
            }
        }
    };
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break Some(status);
        }
        if started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        look(&mut seen);
        std::thread::sleep(Duration::from_millis(30));
    };
    // Once more after pi is gone: its last write (idle) can come between two looks and the exit.
    look(&mut seen);
    let (_out, err) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    let tail: String = err
        .chars()
        .rev()
        .take(800)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    c.check(
        "pi ran the prompt",
        status.is_some_and(|s| s.success()),
        &tail,
    );
    let asked = requests.lock().expect("lock").len();
    c.equal(
        "the fake was asked twice (the reply, then after the command)",
        asked,
        2,
    );

    let working: Vec<&Value> = seen.iter().filter(|d| d["state"] == "working").collect();
    c.check(
        "live: pi working",
        !working.is_empty(),
        seen.iter().take(3).collect::<Vec<_>>(),
    );
    let thinking_len = |d: &Value| {
        d["message"]["content"]
            .as_array()
            .and_then(|a| a.iter().find(|b| b["type"] == "thinking"))
            .map(|b| b["thinking"].as_str().unwrap_or("").len())
    };
    let lens: Vec<usize> = working.iter().filter_map(|d| thinking_len(d)).collect();
    let mut sorted = lens.clone();
    sorted.sort();
    c.check(
        "live: the reasoning as it comes in, growing",
        lens.len() >= 3 && lens == sorted && lens.first() < lens.last(),
        &lens,
    );
    let texts = working.iter().any(|d| {
        d["message"]["content"].as_array().is_some_and(|a| {
            a.iter()
                .any(|b| b["type"] == "text" && b["text"].as_str().is_some_and(|t| !t.is_empty()))
        })
    });
    c.check("live: then the text", texts, ());
    let running: Vec<&&Value> = working
        .iter()
        .filter(|d| d["tools"].as_array().is_some_and(|t| !t.is_empty()))
        .collect();
    let outs: Vec<&str> = running
        .iter()
        .map(|d| d["tools"][0]["output"].as_str().unwrap_or(""))
        .collect();
    c.check(
        "live: the command running, its output so far",
        running.first().is_some_and(|d| {
            d["tools"][0]["arguments"]["command"]
                .as_str()
                .unwrap_or("")
                .starts_with("echo one")
        }) && outs.iter().any(|o| o.contains("one") && !o.contains("two")),
        &outs,
    );
    let sessions_str = sessions.to_string_lossy().into_owned();
    c.check(
        "live: where pi writes the conversation",
        working.last().is_some_and(|d| {
            d["sessionFile"]
                .as_str()
                .unwrap_or("")
                .starts_with(&sessions_str)
        }),
        working.last(),
    );
    let n = pings.load(Ordering::Relaxed);
    c.check(
        "live: it also pings the session's socket to push updates (not only the file)",
        n >= 3,
        n,
    );
    c.check(
        "live: idle at the end, nothing left",
        seen.last().is_some_and(|d| {
            d["state"] == "idle"
                && d["message"].is_null()
                && d["tools"].as_array().is_none_or(|t| t.is_empty())
        }),
        seen.last(),
    );

    let files = jsonl_files(&sessions);
    c.equal("pi wrote one conversation", files.len(), 1);
    if let Some(file) = files.first() {
        let mut conv = Conversation::new(file, Some(live.clone()));
        let es: Vec<Value> = conv.changes().iter().map(Change::to_json).collect();
        let roles: Vec<&str> = es
            .iter()
            .map(|e| e["role"].as_str().unwrap_or(""))
            .collect();
        c.equal(
            "read back: you, the reply, the command, the answer",
            roles,
            vec![
                "notice",
                "notice",
                "user",
                "assistant",
                "toolResult",
                "assistant",
            ],
        );
        let r = es
            .iter()
            .find(|e| e["role"] == "assistant")
            .cloned()
            .unwrap_or_default();
        c.equal(
            "read back: the reply's reasoning, text and call",
            kinds(&r),
            vec!["thinking".to_string(), "text".into(), "toolCall".into()],
        );
        let t = es
            .iter()
            .find(|e| e["role"] == "toolResult")
            .cloned()
            .unwrap_or_default();
        let cmd = &t["command"];
        c.check(
            "read back: the command, its output and exit code",
            cmd["exit"] == 0
                && cmd["output"]
                    .as_str()
                    .is_some_and(|o| o.contains("one") && o.contains("two"))
                && t["call"]["target"]
                    .as_str()
                    .unwrap_or("")
                    .starts_with("echo one"),
            cmd,
        );
        c.check(
            "read back: nothing live",
            !es.iter()
                .any(|e| e["id"].as_str().unwrap_or("").starts_with("live:")),
            (),
        );
        c.equal(
            "read back: the answer",
            es.last().map(|e| e["content"].clone()),
            Some(json!([{"type": "text", "text": "Done: it printed one and two."}])),
        );
        // Beyond the Python checks: the prompt is the one message a person sent.
        let inputs = jardin_agents::ConversationReader::user_inputs(&mut conv);
        c.check(
            "read back: the one message a person sent",
            inputs.len() == 1 && inputs[0].text == "Say hello" && inputs[0].at.is_some(),
            &inputs,
        );
    }
    c.done("test_pi_live");
}
