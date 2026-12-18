//! The registry, the user's tool files and the routes, end to end (Python runs the files).

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use http::{Method, Request, StatusCode};
use jardin_core::config::StaticConfig;
use jardin_core::events::UiHub;
use jardin_core::paths::Paths;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::testutil::{MemFiles, have};
use crate::userfiles::host::HostProgram;
use crate::{Tools, routes};

/// The tool file of the end-to-end tests.
const E2E_TOOLS: &str = r#"
def multiply(a: float, b: float) -> float:
    """Multiplies two numbers."""
    return a * b


def add_numbers(a: int, b: int = 0) -> int:
    """Adds two whole numbers.

    Args:
        a: The first number.
        b: The second number.
    """
    return a + b


def always_fails(reason: str) -> str:
    """Fails on purpose."""
    raise RuntimeError(reason)


def _helper():
    pass
"#;

const TYPED: &str = r#""""Typed tools.

More text that isn't the description."""
import enum
from typing import Literal, Optional


class Color(enum.Enum):
    RED = "red"
    BLUE = "blue"


def kinds(s: str, n: int, x: float, flag: bool, items: list[int], mode: Literal["a", "b"],
          color: Color, maybe: Optional[int] = None, anything=None, **rest):
    """Takes every kind.

    Args:
        s: A string,
            on two lines.
        n (int): A number.

    Returns:
        Nothing much.
    """
    return {"s": s, "n": n, "items": items, "color": str(color)}


async def later(text: str) -> str:
    return text.upper()


def shows(_ctx, name: str = "a.txt") -> dict:
    """Attaches a file."""
    print("this goes to stderr, not into the protocol")
    rec = _ctx.attach(name, "text/plain", b"hello")
    return {"chat": _ctx.chat_id, "attached": rec}


def odd() -> set:
    return {1}


counter = 0


def count() -> int:
    global counter
    counter += 1
    return counter
"#;

struct Rig {
    dir: tempfile::TempDir,
    tools: Arc<Tools>,
    files: Arc<MemFiles>,
    ui: UiHub,
}

fn rig() -> Option<Rig> {
    if !have("python3") {
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    let files = Arc::new(MemFiles::default());
    let tools = Tools::new(&Paths::at(dir.path().join("data")), files.clone()).unwrap();
    let ui = UiHub::new();
    tools.connect(
        ui.clone(),
        Arc::new(StaticConfig(json!({"function_timeout": 5}))),
    );
    Some(Rig {
        dir,
        tools,
        files,
        ui,
    })
}

impl Rig {
    fn write(&self, name: &str, source: &str) {
        std::fs::write(self.dir.path().join("data/tools").join(name), source).unwrap();
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        self.tools
            .call(name, args, Duration::from_secs(5), "chat-1")
            .await
    }

    async fn http(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        let req = req
            .body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        let resp = routes(self.tools.clone()).oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

fn named<'a>(public: &'a Value, name: &str) -> &'a Value {
    public["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or(&Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_files_are_declared_as_before() {
    let Some(r) = rig() else { return };
    r.write("e2e_tools.py", E2E_TOOLS);
    r.write("broken.py", "def oops(:\n");
    r.write("typed.py", TYPED);
    let p = r.tools.public();
    let names: Vec<&str> = p["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    for n in [
        "multiply",
        "add_numbers",
        "always_fails",
        "browser_navigate",
        "shell_run",
        "kinds",
        "later",
        "shows",
    ] {
        assert!(names.contains(&n), "{n}: {names:?}");
    }
    assert!(!names.contains(&"_helper"));
    let add = named(&p, "add_numbers");
    assert_eq!(add["parameters"]["required"], json!(["a"]));
    assert_eq!(
        add["parameters"]["properties"]["b"],
        json!({"type": "integer", "description": "The second number."})
    );
    assert_eq!(add["source"], "e2e_tools.py");
    assert_eq!(add["toolset"], "file:e2e_tools.py");
    assert_eq!(add["enabled"], true);
    let errors = p["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|e| e["file"] == "broken.py"
                && e["error"].as_str().unwrap().starts_with("SyntaxError")),
        "{errors:?}"
    );

    let kinds = &named(&p, "kinds")["parameters"];
    assert_eq!(
        kinds["properties"],
        json!({
            "s": {"type": "string", "description": "A string, on two lines."},
            "n": {"type": "integer", "description": "A number."},
            "x": {"type": "number"}, "flag": {"type": "boolean"},
            "items": {"type": "array", "items": {"type": "integer"}},
            "mode": {"type": "string", "enum": ["a", "b"]},
            "color": {"type": "string", "enum": ["red", "blue"]},
            "maybe": {"type": "integer"}, "anything": {"type": "string"}
        })
    );
    assert_eq!(
        kinds["required"],
        json!(["s", "n", "x", "flag", "items", "mode", "color"])
    );
    assert_eq!(named(&p, "kinds")["description"], "Takes every kind.");
    assert_eq!(named(&p, "later")["description"], "later");
    assert!(
        named(&p, "shows")["parameters"]["properties"]
            .get("_ctx")
            .is_none()
    );

    let sets = p["toolsets"].as_array().unwrap();
    let ids: Vec<&str> = sets.iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "browser",
            "shell",
            "file:broken.py",
            "file:e2e_tools.py",
            "file:typed.py"
        ]
    );
    let typed = &sets[4];
    assert_eq!(typed["description"], "Typed tools.");
    assert_eq!(
        (
            typed["builtin"].clone(),
            typed["status"].clone(),
            typed["settings"].clone()
        ),
        (json!(false), json!(null), json!({}))
    );
    let shell = &sets[1];
    assert_eq!(shell["settings"]["memory_mb"], 8192);
    assert_eq!(shell["settings"]["cpu_cores"], 1);
    assert!(shell["status"]["detail"].is_string());
    assert_eq!(
        p["config"],
        r.dir.path().join("data/tools.json").display().to_string()
    );

    // A second definition of a name: the later file's is used, and the Tools tab says so.
    r.write(
        "zz_again.py",
        "def multiply(a: int) -> int:\n    return -a\n",
    );
    let p = r.tools.public();
    assert!(
        p["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["file"] == "zz_again.py"
                && e["error"] == "multiply is also defined in e2e_tools.py; this one is used")
    );
    assert_eq!(
        r.call("multiply", json!({"a": 2})).await["response"],
        json!({"result": -2})
    );

    let (decls, missing) =
        r.tools
            .declarations(&["add_numbers".into(), "nope".into(), "browser_close".into()]);
    assert_eq!(missing, ["nope"]);
    assert_eq!(decls[0]["name"], "add_numbers");
    // No parameters: AI Studio gets no schema at all.
    assert_eq!(
        decls[1],
        json!({"name": "browser_close", "description": "Closes this chat's browser: every tab, cookie and login in it."})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn calls_answer_as_before() {
    let Some(r) = rig() else { return };
    r.write("e2e_tools.py", E2E_TOOLS);
    r.write("typed.py", TYPED);
    let c = r.call("multiply", json!({"a": 6, "b": 7})).await;
    assert_eq!(c["response"], json!({"result": 42}));
    let keys: Vec<&String> = c.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["name", "args", "response", "error", "ms", "files"]);
    assert_eq!(
        r.call("add_numbers", json!({"a": 2.0, "b": 3})).await["response"],
        json!({"result": 5})
    );
    let f = r
        .call("always_fails", json!({"reason": "on-purpose"}))
        .await;
    assert_eq!(f["response"], json!({"error": "RuntimeError: on-purpose"}));
    assert_eq!(f["error"], "RuntimeError: on-purpose");
    let m = r.call("mystery", json!({"q": "x"})).await;
    assert_eq!(
        m["error"],
        "There is no function named 'mystery' on this computer."
    );
    assert_eq!(
        r.call("multiply", json!([1])).await["error"],
        "The arguments must be a JSON object."
    );
    assert_eq!(r.call("multiply", Value::Null).await["args"], json!({}));
    let w = r.call("add_numbers", json!({"b": 1})).await;
    assert_eq!(
        w["error"],
        "Wrong arguments for add_numbers: missing a required argument: 'a'"
    );
    let w = r.call("add_numbers", json!({"a": 1, "zz": 1})).await;
    assert_eq!(
        w["error"],
        "Wrong arguments for add_numbers: got an unexpected keyword argument 'zz'"
    );
    let k = r.call("kinds", json!({"s": "x", "n": 3.0, "x": 1, "flag": true, "items": [1.0, 2.0], "mode": "a", "color": "red"})).await;
    assert_eq!(
        k["response"],
        json!({"s": "x", "n": 3, "items": [1, 2], "color": "red"}),
        "{k}"
    );
    assert_eq!(
        r.call("later", json!({"text": "hi"})).await["response"],
        json!({"result": "HI"})
    );
    assert_eq!(
        r.call("odd", json!({})).await["response"],
        json!({"result": "{1}"})
    );
    // _ctx: the chat's id and attach(); what the tool prints doesn't break the protocol.
    let s = r.call("shows", json!({"name": "n.txt"})).await;
    assert_eq!(s["response"]["chat"], "chat-1", "{s}");
    assert_eq!(
        s["files"],
        json!([{"id": "f1", "name": "n.txt", "type": "text/plain"}])
    );
    assert_eq!(r.files.files.lock().unwrap()[0].2, b"hello");
    // Built-ins check their arguments the same way.
    let b = r.call("shell_write_file", json!({"path": "x"})).await;
    assert_eq!(
        b["error"],
        "Wrong arguments for shell_write_file: missing a required argument: 'content'"
    );
    // One copy of the host answers one call after another, so module state carries over.
    assert_eq!(
        r.call("count", json!({})).await["response"],
        json!({"result": 1})
    );
    assert_eq!(
        r.call("count", json!({})).await["response"],
        json!({"result": 2})
    );
    // A changed file is imported again.
    r.write(
        "e2e_tools.py",
        "def multiply(a: int, b: int) -> int:\n    return 7\n",
    );
    assert_eq!(
        r.call("multiply", json!({"a": 1, "b": 1})).await["response"],
        json!({"result": 7})
    );
    assert_eq!(
        r.call("count", json!({})).await["response"],
        json!({"result": 1})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_past_its_limit_kills_the_host() {
    let Some(r) = rig() else { return };
    let pidfile = r.dir.path().join("pid");
    r.write(
        "slow.py",
        &format!(
            "import os, time\n\ndef slow() -> str:\n    open({:?}, 'w').write(str(os.getpid()))\n    time.sleep(30)\n    return 'late'\n\n\
             def quick() -> str:\n    return 'ok'\n\ndef dies() -> str:\n    os._exit(3)\n\n\
             def own() -> str:\n    time.sleep(3)\n    return 'late'\nown.timeout = 0.5\n",
            pidfile.display().to_string()
        ),
    );
    let t0 = Instant::now();
    let c = r
        .tools
        .call("slow", json!({}), Duration::from_secs(1), "c")
        .await;
    assert_eq!(c["error"], "slow didn't finish within 1 seconds.");
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().parse().unwrap();
    let mut gone = false;
    for _ in 0..50 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // Gone, or a zombie waiting to be reaped.
        if stat.is_empty()
            || stat
                .rsplit(')')
                .next()
                .is_some_and(|s| s.trim_start().starts_with('Z'))
        {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(gone, "the timed-out host is still running");
    assert_eq!(
        r.call("quick", json!({})).await["response"],
        json!({"result": "ok"})
    );
    let d = r.call("dies", json!({})).await;
    assert!(
        d["error"]
            .as_str()
            .unwrap()
            .starts_with("RuntimeError: the tool host stopped while running dies"),
        "{d}"
    );
    assert_eq!(
        r.call("quick", json!({})).await["response"],
        json!({"result": "ok"})
    );
    let o = r
        .tools
        .call("own", json!({}), Duration::from_secs(60), "c")
        .await;
    assert_eq!(o["error"], "own didn't finish within 0.5 seconds.");
}

#[test]
fn a_file_that_hangs_on_import_doesnt_stop_the_others() {
    if !have("python3") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("tools");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("hangs.py"), "import time\ntime.sleep(30)\n").unwrap();
    std::fs::write(folder.join("fine.py"), "def f() -> int:\n    return 1\n").unwrap();
    std::fs::write(folder.join("exits.py"), "import sys\nsys.exit(2)\n").unwrap();
    let mut program = HostProgram::install(dir.path(), &folder).unwrap();
    program.describe_limit = Duration::from_secs(1);
    let out = program.describe(&["hangs.py".into(), "fine.py".into(), "exits.py".into()]);
    let by: std::collections::HashMap<_, _> = out.iter().map(|d| (d.file.as_str(), d)).collect();
    assert_eq!(
        by["hangs.py"].error.as_deref(),
        Some("TimeoutError: loading took longer than 1 seconds")
    );
    assert_eq!(by["fine.py"].functions[0].name, "f");
    assert_eq!(
        by["exits.py"].error.as_deref(),
        Some("SystemExit: 2 (line 2)")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_and_switches() {
    let Some(r) = rig() else { return };
    r.tools
        .update_config(Some(vec!["shell_reset".into()]), None)
        .unwrap();
    assert!(named(&r.tools.public(), "shell_reset").is_null());
    assert_eq!(
        r.tools.declarations(&["shell_reset".into()]).1,
        ["shell_reset"]
    );
    assert_eq!(
        r.call("shell_reset", json!({})).await["error"],
        "The function shell_reset is turned off on this computer."
    );
    r.tools.update_config(Some(vec![]), None).unwrap();
    let set = |v: Value| {
        r.tools
            .update_config(None, Some(v.as_object().unwrap().clone()))
    };
    assert_eq!(
        set(json!({"shell": {"memory_mb": "lots"}})),
        Err("Memory (MB) must be a number".into())
    );
    assert_eq!(
        set(json!({"nope": {}})),
        Err("There is no toolset nope".into())
    );
    assert_eq!(
        set(json!({"shell": {"colour": 1}})),
        Err("Shell sandbox has no setting colour".into())
    );
    set(json!({"shell": {"memory_mb": "4096", "network": "full"}, "browser": {"block_private": false}})).unwrap();
    let p = r.tools.public();
    let sets = p["toolsets"].as_array().unwrap();
    assert_eq!(sets[1]["settings"]["memory_mb"], 4096);
    assert_eq!(sets[1]["settings"]["network"], "full");
    assert_eq!(sets[0]["settings"]["block_private"], false);
    let saved: Value = serde_json::from_str(
        &std::fs::read_to_string(r.dir.path().join("data/tools.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        saved["settings"]["shell"],
        json!({"memory_mb": 4096, "network": "full"})
    );
    assert_eq!(saved["disabled"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tools_tab_routes() {
    let Some(r) = rig() else { return };
    let mut ui = r.ui.subscribe();
    let (s, v) = r.http(Method::GET, "/api/tools", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["toolsets"].as_array().unwrap().len() >= 2);
    let (s, v) = r.http(Method::GET, "/api/functions", None).await;
    assert_eq!((s, v["folder"].is_string()), (StatusCode::OK, true));

    // A new file from the template; making it twice is refused.
    let (s, v) = r
        .http(Method::PUT, "/api/tools/files/e2e_new.py", Some(json!({})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["functions"].clone(), v["error"].clone()),
        (json!(["word_count"]), Value::Null)
    );
    assert!(v["tools"]["toolsets"].is_array());
    let pushed = ui.recv().await.unwrap();
    assert_eq!(pushed["type"], "functions");
    let (s, v) = r
        .http(Method::PUT, "/api/tools/files/e2e_new.py", Some(json!({})))
        .await;
    assert_eq!(
        (s, v),
        (
            StatusCode::CONFLICT,
            json!({"detail": "e2e_new.py already exists"})
        )
    );
    let test = json!({"name": "word_count", "args": {"text": "a b c"}});
    let (_, v) = r.http(Method::POST, "/api/tools/test", Some(test)).await;
    assert_eq!(v["response"], json!({"words": 3, "characters": 5}), "{v}");
    let (_, v) = r
        .http(Method::GET, "/api/tools/files/e2e_new.py", None)
        .await;
    assert_eq!(v, json!({"name": "e2e_new.py", "source": crate::NEW_FILE}));

    // Edited at once.
    let src = json!({"source": "def word_count(text: str) -> int:\n    return 7\n"});
    r.http(Method::PUT, "/api/tools/files/e2e_new.py", Some(src))
        .await;
    let (_, v) = r
        .http(
            Method::POST,
            "/api/tools/test",
            Some(json!({"name": "word_count", "args": {"text": "x"}})),
        )
        .await;
    assert_eq!(v["response"], json!({"result": 7}));
    let (s, v) = r
        .http(
            Method::PUT,
            "/api/tools/files/bad.py",
            Some(json!({"source": "def x(:\n"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        v["error"].as_str().unwrap().starts_with("SyntaxError") && v["functions"] == json!([]),
        "{v}"
    );

    // Gone at once.
    let (s, _) = r
        .http(Method::DELETE, "/api/tools/files/e2e_new.py", None)
        .await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = r.http(Method::GET, "/api/functions", None).await;
    assert!(named(&v, "word_count").is_null());

    let (s, v) = r
        .http(Method::GET, "/api/tools/files/..%2Fx.py", None)
        .await;
    assert_eq!(
        (s, v),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "A tool file name is letters, digits, _ and -, ending in .py"})
        )
    );
    let (s, v) = r
        .http(Method::GET, "/api/tools/files/missing.py", None)
        .await;
    assert_eq!(
        (s, v),
        (
            StatusCode::NOT_FOUND,
            json!({"detail": "No such tool file"})
        )
    );
    let (s, v) = r
        .http(
            Method::PUT,
            "/api/tools/config",
            Some(json!({"settings": {"shell": {"memory_mb": "lots"}}})),
        )
        .await;
    assert_eq!(
        (s, v),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "Memory (MB) must be a number"})
        )
    );
    let (s, v) = r
        .http(
            Method::PUT,
            "/api/tools/config",
            Some(json!({"disabled": ["shell_reset"]})),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(named(&v, "shell_reset").is_null());
    let (s, _) = r
        .http(
            Method::PUT,
            "/api/tools/config",
            Some(json!({"disabled": [3]})),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, v) = r
        .http(
            Method::POST,
            "/api/tools/test",
            Some(json!({"name": "shell_reset"})),
        )
        .await;
    assert!(
        v["response"]["error"]
            .as_str()
            .unwrap()
            .contains("turned off"),
        "{v}"
    );
}
