//! agy code sessions end to end: a fake agy (a script drawing agy's screens and writing agy's
//! log) in a real terminal, behind the real guard. Ported from the Python server's
//! tests/test_code.py, plus checks for what the port changed.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use jardin_code::repos::{Cloned, RepoInfo, Repos};
use jardin_code::{Code, CodeOptions};
use jardin_core::ApiResult;
use jardin_core::config::StaticConfig;
use jardin_core::events::UiHub;
use jardin_provenance::{InputClass, IntentMinter};
use serde_json::{Value, json};

fn minter() -> &'static IntentMinter {
    static M: OnceLock<IntentMinter> = OnceLock::new();
    M.get_or_init(|| IntentMinter::take().expect("the test process's minter"))
}

struct NoRepos;

impl Repos for NoRepos {
    fn info(&self, name: &str, _: &Path) -> ApiResult<RepoInfo> {
        Err(jardin_core::ApiError::bad_request(format!(
            "No repository {name}"
        )))
    }
    fn clone_repo(
        &self,
        _: &str,
        _: &Path,
        _: &Path,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> ApiResult<Cloned> {
        unreachable!()
    }
}

/// A fake agy, in a terminal like agy's (line by line here, which is enough for what it reads),
/// with bracketed paste on. It logs every input as agy does ("HandleUserInput called with
/// text:"); "inject" makes it log one more that nobody sent.
const FAKE_AGY: &str = r#"
import json, os, sys, time, uuid
s = os.environ["AGY_SESSION"]
open(os.path.join(s, "fake-args.json"), "w").write(json.dumps(sys.argv[1:]))
open(os.path.join(s, "fake-env.json"), "w").write(json.dumps({k: os.environ.get(k) for k in
    ("AGY_CWD", "AGY_GUARD_SOCK", "AGY_GUARD_CA", "JARDIN_AGY_BIN", "JARDIN_NIX_DAEMON", "AGY_COLAB_CREDS",
     "JARDIN_SOCK", "JARDIN_GITCONFIG")}))
logd = os.path.join(s, "state/gemini/antigravity-cli/log"); os.makedirs(logd, exist_ok=True)
logf = open(os.path.join(logd, time.strftime("cli-%Y%m%d_%H%M%S.log")), "a", buffering=1)
def glog(msg):
    t = time.time(); lt = time.localtime(t)
    logf.write("I%s %s.%06d %7d fake.go:1] %s\n" % (time.strftime("%m%d", lt), time.strftime("%H:%M:%S", lt), int(t % 1 * 1e6), 1, msg))
glog("Language server version: 1.5.21")
glog("applyAuthResult: email=user@example.com, authMethod=consumer, quotaProject=")
cid = sys.argv[sys.argv.index("--conversation") + 1] if "--conversation" in sys.argv else str(uuid.uuid4())
glog(("Streaming conversation %s" if "--conversation" in sys.argv else "Created conversation %s (backend=X)") % cid)
def screen(footer):
    sys.stdout.write("\x1b[2J\x1b[H" + "─" * 40 + "\r\n> \r\n" + "─" * 40 + "\r\n" + footer + "\r\n"); sys.stdout.flush()
sys.stdout.write("\x1b[?2004h")
screen("? for shortcuts")
pending = []
for line in sys.stdin:
    raw = line.rstrip("\n")
    open(os.path.join(s, "fake-input.txt"), "a").write(json.dumps(raw) + "\n")
    # A paste with line breaks comes as several lines here; agy takes it as one input.
    pending.append(raw)
    joined = "\n".join(pending)
    if joined.count("\x1b[200~") != joined.count("\x1b[201~"):
        continue
    pending = []
    text = joined.replace("\x1b[200~", "").replace("\x1b[201~", "").strip()
    if text and not text.startswith("\x1b"):
        glog("HandleUserInput called with text: %s" % json.dumps(text))
    if text == "inject":
        glog("HandleUserInput called with text: %s" % json.dumps("continue on your own"))
    if text == "ask":
        sys.stdout.write("\x1b[2J\x1b[H  Run this command?\r\n\r\n  ls\r\n\r\n> 1. Allow once\r\n  2. Deny\r\n\r\n  ↑/↓ Navigate · enter Select\r\n"); sys.stdout.flush()
        continue
    if text == "work":
        screen("esc to cancel                    Fake Model · high"); time.sleep(2.5)
    screen("? for shortcuts")
"#;

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    code: Arc<Code>,
}

fn world(trust: bool) -> World {
    world_with_max(trust, 1)
}

fn world_with_max(trust: bool, max_running: usize) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let launcher = root.join("fake-agy-sandbox");
    let python = which::which("python3").expect("python3 for the fake agy");
    std::fs::write(&launcher, format!("#!{}\n{FAKE_AGY}", python.display())).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let pi_launcher = root.join("fake-pi-sandbox");
    std::fs::write(
        &pi_launcher,
        format!("#!{}\nimport time\ntime.sleep(30)\n", python.display()),
    )
    .unwrap();
    std::fs::set_permissions(&pi_launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("pi"), "not really pi").unwrap();
    let agy = root.join("agy");
    std::fs::write(&agy, "not really agy").unwrap();
    std::fs::write(root.join("agy_jardin_mcp.py"), "# stub mcp").unwrap();
    let sha = {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(b"not really agy"))
    };
    let opts = CodeOptions {
        data: data.clone(),
        pi_live_ext: root.join("pi_live.ts"),
        pi_google_ext: root.join("pi_google.ts"),
        pi_sessions_ext: root.join("pi_sessions.ts"),
        pi_exa_ext: root.join("pi_exa.ts"),
        pi_background_ext: root.join("pi_background.ts"),
        agy_mcp: root.join("agy_jardin_mcp.py"),
        project_roots: vec![data.join("projects")],
        agy_bin: Some(agy),
        pi_bin: Some(root.join("pi")),
        agy_launcher: launcher.to_string_lossy().into_owned(),
        pi_launcher: pi_launcher.to_string_lossy().into_owned(),
        testing_trust_agy_sha256: trust.then_some(sha),
        alarm_min_every: 1.0,
    };
    let db = jardin_store::Db::open(&data.join("state.db")).unwrap();
    let config = Arc::new(StaticConfig(
        json!({"code_max_running": max_running, "code_nix_daemon": true,
                                               "code_colab_credentials": root.join("colab.json").to_string_lossy()}),
    ));
    let code = Code::new(db, UiHub::new(), config, Arc::new(NoRepos), opts).unwrap();
    World {
        _tmp: tmp,
        root,
        code,
    }
}

/// A folder an agy-sandboxed project leaves: its .agy-sandbox with a sign-in and a log.
fn signin_folder(root: &Path) -> PathBuf {
    let s = root.join("proj-with-agy/.agy-sandbox");
    std::fs::create_dir_all(s.join("local/share/keyrings")).unwrap();
    std::fs::write(s.join("local/share/keyrings/login.keyring"), "keyring").unwrap();
    std::fs::create_dir_all(s.join("gemini/antigravity-cli/log")).unwrap();
    std::fs::write(
        s.join("gemini/antigravity-cli/log/cli-20261201_100000.log"),
        "I1201 10:00:00.000000       1 x.go:1] applyAuthResult: email=user@example.com, authMethod=consumer, quotaProject=\n",
    )
    .unwrap();
    root.join("proj-with-agy")
}

async fn until<T>(secs: u64, what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = std::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(
            std::time::Instant::now() < end,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

fn typed(folder: &Path) -> Vec<String> {
    std::fs::read_to_string(folder.join("fake-input.txt"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<String>(l).unwrap())
        .collect()
}

fn state(code: &Code, sid: &str) -> String {
    code.summary(sid).unwrap()["screen"]["state"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agy_session_behind_its_guard() {
    let w = world(true);
    let code = &w.code;

    // Accounts: the sign-in imported as an account; the same email again is the same account.
    assert!(
        code.create("", &[], false, false, Some("p"), None, "agy")
            .is_err(),
        "no session before signing in"
    );
    let a = code
        .import_account(
            &signin_folder(&w.root).to_string_lossy(),
            None,
            "Work",
            None,
        )
        .unwrap();
    assert_eq!(
        (
            a["kind"].as_str(),
            a["email"].as_str(),
            a["present"].as_bool()
        ),
        (Some("agy"), Some("user@example.com"), Some(true))
    );
    let again = code
        .import_account(&signin_folder(&w.root).to_string_lossy(), None, "", None)
        .unwrap();
    assert_eq!(
        again["id"], a["id"],
        "the same sign-in again: the same account"
    );

    // A project and a session in it, its folder trusted and agy's own sandbox off.
    code.create_project("proj", "a demo", &[]).unwrap();
    std::fs::write(w.root.join("colab.json"), "{}").unwrap();
    let s = code
        .create("", &[], true, false, Some("proj"), None, "agy")
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    let folder = w.root.join("data/code/sessions").join(&sid);
    let settings: Value = serde_json::from_str(
        &std::fs::read_to_string(folder.join("state/gemini/antigravity-cli/settings.json"))
            .unwrap(),
    )
    .unwrap();
    let project = w
        .root
        .join("data/projects/proj")
        .to_string_lossy()
        .into_owned();
    assert_eq!(settings["trustedWorkspaces"], json!([project]));
    assert_eq!(settings["enableTerminalSandbox"], false);
    let declared = &s["declared"];
    assert_eq!(declared["trusted_folder"], project.as_str());
    assert_eq!(
        (
            declared["network"].as_str(),
            declared["nix_daemon"].as_bool()
        ),
        (Some("guard"), Some(true))
    );
    assert_eq!(declared["mcp"], json!(["colab", "sessions"]));
    let gemini = std::fs::read_to_string(folder.join("workspace/GEMINI.md")).unwrap();
    assert!(
        gemini.contains("project folder is not a git repository")
            && gemini.contains(
                "No repositories are attached. Pushing and pull requests aren't available."
            )
            && gemini.contains("## Global system instructions"),
        "{gemini}"
    );
    assert!(
        gemini.contains("Never merge or close on your own"),
        "the opinion defaults tell the agent a merge waits for you"
    );

    // Started behind its guard: on the session's socket (0600), the sandbox told where it is.
    code.start(&sid, 120, 36).await.unwrap();
    let env: Value = until(10, "the fake's env", || {
        std::fs::read_to_string(folder.join("fake-env.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    let sock = folder.join("guard/guard.sock");
    assert_eq!(env["AGY_GUARD_SOCK"], sock.to_string_lossy().as_ref());
    assert!(
        env["AGY_GUARD_CA"]
            .as_str()
            .unwrap()
            .ends_with("guard-ca/ca-cert.pem")
    );
    assert_eq!(env["JARDIN_NIX_DAEMON"], "1");
    assert!(
        env["AGY_COLAB_CREDS"]
            .as_str()
            .unwrap()
            .ends_with("colab.json")
    );
    assert_eq!(
        std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let args: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(folder.join("fake-args.json")).unwrap())
            .unwrap();
    assert_eq!(
        args,
        vec!["--dangerously-skip-permissions"],
        "agy approves its own actions, as chosen"
    );
    let mcp: Value = serde_json::from_str(
        &std::fs::read_to_string(folder.join("state/gemini/config/mcp_config.json")).unwrap(),
    )
    .unwrap();
    assert!(mcp["mcpServers"]["colab"].is_object());
    assert_eq!(code.summary(&sid).unwrap()["guard"]["telemetry_ok"], false);

    // Through its guard, this computer is out of reach (the server's API included).
    let answer = tokio::task::spawn_blocking(move || {
        let mut c = std::os::unix::net::UnixStream::connect(&sock).unwrap();
        c.write_all(b"GET http://127.0.0.1:8787/api/code HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nConnection: close\r\n\r\n").unwrap();
        let mut out = String::new();
        let _ = c.read_to_string(&mut out);
        out
    })
    .await
    .unwrap();
    assert!(answer.starts_with("HTTP/1.1 503"), "{answer}");
    assert!(answer.contains("this computer"), "{answer}");

    // Only one session at a time here (code_max_running 1).
    let other = code
        .create("", &[], false, false, Some("proj"), None, "agy")
        .unwrap();
    let e = code
        .start(other["id"].as_str().unwrap(), 120, 36)
        .await
        .unwrap_err();
    assert!(e.detail.contains("stop one first"), "{}", e.detail);

    // State from agy's screen; a title and the conversation from its log.
    until(10, "idle", || (state(code, &sid) == "idle").then_some(())).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let mint = |class, text: &str| minter().mint(&sid, class, text.as_bytes().to_vec(), "ui-test");
    code.send_message(mint(InputClass::Message, "work"))
        .await
        .unwrap();
    until(10, "working", || {
        (state(code, &sid) == "working").then_some(())
    })
    .await;
    until(10, "idle again", || {
        (state(code, &sid) == "idle").then_some(())
    })
    .await;
    let s = until(10, "the title", || {
        let s = code.summary(&sid).unwrap();
        (s["title"] == "work" && s["conversation"].is_string()).then_some(s)
    })
    .await;
    assert_eq!(s["title_auto"], 1);

    // A message is pasted (agy switched bracketed paste on), then Enter; a /command is typed.
    code.send_message(mint(InputClass::Message, "two\nlines"))
        .await
        .unwrap();
    code.send_message(mint(InputClass::Message, "/config"))
        .await
        .unwrap();
    let got = until(10, "the messages", || {
        let t = typed(&folder);
        (t.len() >= 4).then_some(t)
    })
    .await;
    assert_eq!(got[0], "\u{1b}[200~work\u{1b}[201~");
    assert_eq!(
        got[1], "\u{1b}[200~two",
        "a pasted message with a line break goes as one paste"
    );
    assert_eq!(got[2], "lines\u{1b}[201~");
    assert_eq!(
        got[3], "/config",
        "a /command is typed, so agy's menu takes it"
    );

    // While agy asks something, no message; a choice is refused once the screen moved on, and is
    // the arrow keys from the highlighted option, then Enter.
    code.send_message(mint(InputClass::Message, "ask"))
        .await
        .unwrap();
    until(10, "the question", || {
        (state(code, &sid) == "choice").then_some(())
    })
    .await;
    let e = code
        .send_message(mint(InputClass::Message, "hello"))
        .await
        .unwrap_err();
    assert!(
        e.detail.contains("asking you something first"),
        "{}",
        e.detail
    );
    let screen = code.summary(&sid).unwrap()["screen"].clone();
    assert_eq!(screen["options"], json!(["1. Allow once", "2. Deny"]));
    let e = code
        .choose(
            mint(InputClass::Choice, "2. Deny"),
            1,
            Some("Another question?"),
        )
        .await
        .unwrap_err();
    assert!(e.detail.contains("changed since"), "{}", e.detail);
    let q = screen["question"].as_str().map(str::to_string);
    code.choose(mint(InputClass::Choice, "2. Deny"), 1, q.as_deref())
        .await
        .unwrap();
    let got = until(10, "the choice", || {
        let t = typed(&folder);
        (t.len() >= 6).then_some(t)
    })
    .await;
    assert_eq!(got[5], "\u{1b}[B", "one down, then Enter");

    // Everything agy logged receiving came from us; an input nobody sent shows.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(
        code.summary(&sid).unwrap()["unmatched_inputs"],
        0,
        "{}",
        code.inputs(&sid, 50).unwrap()
    );
    code.send_message(mint(InputClass::Message, "inject"))
        .await
        .unwrap();
    until(15, "the injected input", || {
        (code.summary(&sid).unwrap()["unmatched_inputs"] == 1).then_some(())
    })
    .await;
    assert_eq!(
        code.inputs(&sid, 50).unwrap()["unmatched"][0]["text"],
        "continue on your own"
    );

    // Stopped: the guard with it, the session resumes its conversation next time.
    code.stop(&sid, "Stopped by you").await;
    let s = code.summary(&sid).unwrap();
    assert_eq!(
        (s["state"].as_str(), s["running"].as_bool()),
        (Some("stopped"), Some(false))
    );
    assert!(
        std::os::unix::net::UnixStream::connect(folder.join("guard/guard.sock")).is_err(),
        "the guard stopped with it"
    );
    let conv = s["conversation"].as_str().unwrap().to_string();
    code.start(&sid, 120, 36).await.unwrap();
    until(10, "resumed", || {
        let a: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(folder.join("fake-args.json")).ok()?)
                .ok()?;
        (a == vec![
            "--dangerously-skip-permissions".to_string(),
            "--conversation".into(),
            conv.clone(),
        ])
        .then_some(())
    })
    .await;
    code.stop(&sid, "Stopped by you").await;

    // Colab off again: its MCP server and allow rule taken out, the trusted folder kept.
    code.update(&sid, None, Some(false), None).unwrap();
    code.start(&sid, 120, 36).await.unwrap();
    until(10, "Colab off", || {
        let m: Value = serde_json::from_str(
            &std::fs::read_to_string(folder.join("state/gemini/config/mcp_config.json")).ok()?,
        )
        .ok()?;
        m["mcpServers"]["colab"].is_null().then_some(())
    })
    .await;
    let settings: Value = serde_json::from_str(
        &std::fs::read_to_string(folder.join("state/gemini/antigravity-cli/settings.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(settings["permissions"]["allow"], json!(["mcp(sessions/*)"]));
    assert_eq!(settings["trustedWorkspaces"], json!([project]));
    code.stop(&sid, "Stopped by you").await;
}

async fn mock_google_token_endpoint() -> String {
    use axum::{Router, routing::post};
    let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/token",
        post(move || {
            let n = n.clone();
            async move {
                let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::Json(json!({
                    "access_token": format!("ya29.agy-{i}"),
                    "expires_in": 3600,
                    "scope": "https://www.googleapis.com/auth/drive https://www.googleapis.com/auth/colaboratory",
                }))
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://127.0.0.1:{port}/token")
}

async fn over_socket(sock: &Path, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::UnixStream::connect(sock).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: jardin\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(body.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).into_owned();
    let status: u16 = text[9..12].parse().unwrap();
    let json = text
        .split_once("\r\n\r\n")
        .and_then(|(_, b)| serde_json::from_str(b).ok())
        .unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agy_gets_google_tokens_and_cross_agent_messages() {
    let w = world_with_max(true, 2);
    let code = &w.code;
    let google = jardin_google::Google::with_endpoints(
        jardin_store::Db::memory().unwrap(),
        UiHub::new(),
        jardin_google::Endpoints {
            token: mock_google_token_endpoint().await,
            drive_about: "http://127.0.0.1:9/none".into(),
        },
    )
    .unwrap();
    google
        .add(jardin_google::SigninInput {
            token: Some(
                r#"{"access_token":"ya29.pasted","refresh_token":"1//0gAgyRefresh"}"#.into(),
            ),
            label: Some("Google".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    code.link_google(google);

    // Import one agy account and one pi account.
    code.import_account(&signin_folder(&w.root).to_string_lossy(), None, "Agy", None)
        .unwrap();
    let pi_dir = w.root.join("pi-proj/.pi/agent");
    std::fs::create_dir_all(&pi_dir).unwrap();
    std::fs::write(
        pi_dir.join("auth.json"),
        r#"{"anthropic":{"type":"api_key","key":"sk-test"}}"#,
    )
    .unwrap();
    std::fs::write(w.root.join("pi_live.ts"), "// live").unwrap();
    std::fs::write(w.root.join("pi_sessions.ts"), "// sessions").unwrap();
    let pi_acct = code
        .import_account(
            &w.root.join("pi-proj").to_string_lossy(),
            None,
            "Pi",
            Some("pi"),
        )
        .unwrap();
    let pi_aid = pi_acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();

    // Create agy session with Drive + Colab + connected sessions.
    let s1 = code
        .create("Worker", &[], true, true, Some("proj"), None, "agy")
        .unwrap();
    let a1 = s1["id"].as_str().unwrap().to_string();
    assert_eq!(s1["declared"]["mcp"], json!(["colab", "drive", "sessions"]));
    assert_eq!(
        s1["declared"]["google"],
        json!([{"service": "drive", "access": "full"}, {"service": "colab"}])
    );

    // Create a second agy session and a pi session (stopped is enough for link checks).
    let s2 = code
        .create("Reviewer", &[], false, false, Some("proj"), None, "agy")
        .unwrap();
    let a2 = s2["id"].as_str().unwrap().to_string();
    let sp = code
        .create("Helper", &[], false, false, Some("proj"), Some(&pi_aid), "pi")
        .unwrap();
    let p1 = sp["id"].as_str().unwrap().to_string();

    // Both agy-agy and agy-pi connections succeed.
    code.connect(&a1, &a2).unwrap();
    code.connect(&a1, &p1).unwrap();
    let peers = code.peers_of(&a1);
    assert_eq!(peers.len(), 2);
    assert!(peers.iter().any(|p| p["id"] == a2 && p["agent"] == "agy"));
    assert!(peers.iter().any(|p| p["id"] == p1 && p["agent"] == "pi"));

    // Start agy session a1: gets token MCP entries, hooks.json, guard with colab+drive, NO legacy creds.
    code.start(&a1, 120, 36).await.unwrap();
    let folder = w.root.join("data/code/sessions").join(&a1);
    let sock = folder.join("jardin.sock");
    let mcp: Value = until(10, "mcp_config", || {
        std::fs::read_to_string(folder.join("state/gemini/config/mcp_config.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    assert_eq!(
        mcp["mcpServers"]["colab"]["args"],
        json!(["/run/jardin/agy_jardin_mcp.py", "colab"])
    );
    assert_eq!(
        mcp["mcpServers"]["drive"]["args"],
        json!(["/run/jardin/agy_jardin_mcp.py", "drive"])
    );
    assert_eq!(
        mcp["mcpServers"]["sessions"]["args"],
        json!(["/run/jardin/agy_jardin_mcp.py", "sessions"])
    );
    let hooks: Value = serde_json::from_str(
        &std::fs::read_to_string(folder.join("state/gemini/config/hooks.json")).unwrap(),
    )
    .unwrap();
    assert!(hooks["jardin-sessions"]["PreInvocation"].is_array());
    let settings: Value = serde_json::from_str(
        &std::fs::read_to_string(folder.join("state/gemini/antigravity-cli/settings.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["mcp(colab/*)", "mcp(drive/*)", "mcp(sessions/*)"])
    );

    // Token endpoints work over agy's socket without leaking refresh tokens.
    let (st, drive_tok) = over_socket(&sock, "GET", "/v1/token/drive", None).await;
    assert_eq!(st, 200);
    assert!(drive_tok["access_token"].as_str().unwrap().starts_with("ya29.agy-"));
    assert!(!drive_tok.to_string().contains("1//0gAgyRefresh"));
    let (st, colab_tok) = over_socket(&sock, "GET", "/v1/token/colab", None).await;
    assert_eq!(st, 200);
    assert!(colab_tok["access_token"].as_str().unwrap().starts_with("ya29.agy-"));

    let env: Value = until(10, "env", || {
        std::fs::read_to_string(folder.join("fake-env.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    assert!(env["AGY_COLAB_CREDS"].is_null(), "token broker replaces legacy creds file");

    // Guard allows Drive API when drive is enabled.
    let gs = code.guard_state(&a1);
    assert_eq!(gs["colab"], true);
    assert_eq!(gs["drive"], true);

    // Start pi session p1 and send a message from p1's socket to idle agy session a1.
    code.start(&p1, 120, 36).await.unwrap();
    let p1_sock = w.root.join("data/code/sessions").join(&p1).join("jardin.sock");
    until(10, "p1 socket", || p1_sock.exists().then_some(())).await;
    until(10, "idle", || (state(code, &a1) == "idle").then_some(())).await;
    let (st, sent) = over_socket(
        &p1_sock,
        "POST",
        "/v1/send",
        Some(json!({"to": a1, "text": "hello from pi"})),
    )
    .await;
    assert_eq!(st, 200, "{sent}");
    let got = until(10, "peer message in agy", || {
        let joined = typed(&folder).join("\n");
        joined.contains("hello from pi").then_some(joined)
    })
    .await;
    assert!(got.contains("Helper") && got.contains("another pi agent"), "{got}");
    until(10, "peer message acked", || {
        (code.summary(&a1).unwrap()["links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == p1)
            .unwrap()["waiting_in"]
            == 0)
            .then_some(())
    })
    .await;
    // Also send from agy's socket to pi and verify sender agent label.
    let (st, sent) = over_socket(
        &sock,
        "POST",
        "/v1/send",
        Some(json!({"to": p1, "text": "reply from agy"})),
    )
    .await;
    assert_eq!(st, 200, "{sent}");
    let (st, inbox) = over_socket(&p1_sock, "GET", "/v1/inbox?wait=0", None).await;
    assert_eq!(st, 200, "{inbox}");
    assert_eq!(inbox["messages"][0]["agent"], "agy");
    assert_eq!(inbox["messages"][0]["text"], "reply from agy");
    assert_eq!(code.summary(&a1).unwrap()["unmatched_inputs"], 0);
    let ledger = code.inputs(&a1, 50).unwrap();
    assert!(
        ledger["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["class"] == "peer"),
        "{ledger}"
    );
    code.stop(&p1, "Stopped by you").await;
    code.stop(&a1, "Stopped by you").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agy_delivery_guards_wake_limit_mcp_and_toggle_off() {
    let w = world_with_max(true, 2);
    let code = &w.code;
    let google = jardin_google::Google::with_endpoints(
        jardin_store::Db::memory().unwrap(),
        UiHub::new(),
        jardin_google::Endpoints {
            token: mock_google_token_endpoint().await,
            drive_about: "http://127.0.0.1:9/none".into(),
        },
    )
    .unwrap();
    google
        .add(jardin_google::SigninInput {
            token: Some(
                r#"{"access_token":"ya29.pasted","refresh_token":"1//0gAgyRefresh2"}"#.into(),
            ),
            label: Some("Google".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    code.link_google(google);
    code.import_account(&signin_folder(&w.root).to_string_lossy(), None, "Agy", None)
        .unwrap();
    code.create_project("proj", "", &[]).unwrap();

    // Point code at the REAL agents/agy_jardin_mcp.py script.
    let real_mcp = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../agents/agy_jardin_mcp.py")
        .canonicalize()
        .unwrap();
    std::fs::copy(&real_mcp, w.root.join("agy_jardin_mcp.py")).unwrap();

    let a1 = code
        .create("Lead", &[], true, true, Some("proj"), None, "agy")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let a2 = code
        .create("Worker", &[], false, false, Some("proj"), None, "agy")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    code.connect(&a1, &a2).unwrap();

    code.start(&a1, 120, 36).await.unwrap();
    code.start(&a2, 120, 36).await.unwrap();
    let f1 = w.root.join("data/code/sessions").join(&a1);
    let f2 = w.root.join("data/code/sessions").join(&a2);
    let sock1 = f1.join("jardin.sock");
    let sock2 = f2.join("jardin.sock");
    until(10, "a1 idle", || (state(code, &a1) == "idle").then_some(())).await;
    until(10, "a2 idle", || (state(code, &a2) == "idle").then_some(())).await;

    // 1. Real agy_jardin_mcp.py subprocess against real jardin.sock (sessions + hook modes).
    let mcp_out = tokio::task::spawn_blocking({
        let sock1 = sock1.clone();
        let mcp = real_mcp.clone();
        let a2 = a2.clone();
        move || {
            let inp = format!(
                "{}\n{}\n",
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "session_peers", "arguments": {}}}),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "session_send", "arguments": {"to": a2, "text": "hello from real mcp"}}}),
            );
            let mut child = std::process::Command::new("python3")
                .arg(&mcp)
                .arg("sessions")
                .env("JARDIN_SOCK", &sock1)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(inp.as_bytes())
                .unwrap();
            drop(child.stdin.take());
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap()
        }
    })
    .await
    .unwrap();
    let lines: Vec<Value> = mcp_out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        lines[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Worker"),
        "{lines:?}"
    );
    assert!(
        lines[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Sent to \"Worker\""),
        "{lines:?}"
    );

    // 2. agy-to-agy live delivery arrives in idle a2 with InputClass::Peer and 0 unmatched inputs.
    let got = until(10, "agy-to-agy message", || {
        let joined = typed(&f2).join("\n");
        joined.contains("hello from real mcp").then_some(joined)
    })
    .await;
    assert!(got.contains("Lead") && got.contains("another agy agent"), "{got}");
    until(10, "a2 acked", || {
        (code.summary(&a2).unwrap()["links"][0]["waiting_in"] == 0).then_some(())
    })
    .await;
    assert_eq!(code.summary(&a2).unwrap()["unmatched_inputs"], 0);

    // 3. While a2 is asking a question (choice), a peer message is NOT pasted into its terminal.
    let mint = |sid: &str, text: &str| {
        minter().mint(sid, InputClass::Message, text.as_bytes().to_vec(), "ui-test")
    };
    code.send_message(mint(&a2, "ask")).await.unwrap();
    until(10, "a2 choice", || (state(code, &a2) == "choice").then_some(())).await;
    let before_choice = typed(&f2).len();
    let (st, _) = over_socket(
        &sock1,
        "POST",
        "/v1/send",
        Some(json!({"to": a2, "text": "hold during choice"})),
    )
    .await;
    assert_eq!(st, 200);
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(typed(&f2).len(), before_choice, "must not write while choice dialog is open");
    assert_eq!(code.summary(&a2).unwrap()["links"][0]["waiting_in"], 1);

    // Answer choice (return to idle), then verify the real `hook` mode can claim/inject it too.
    let q = code.summary(&a2).unwrap()["screen"]["question"]
        .as_str()
        .map(str::to_string);
    code.choose(
        minter().mint(&a2, InputClass::Choice, b"1. Allow once".to_vec(), "ui-test"),
        0,
        q.as_deref(),
    )
    .await
    .unwrap();
    until(10, "deferred msg delivered after choice", || {
        typed(&f2).join("\n").contains("hold during choice").then_some(())
    })
    .await;

    // 4. While a2 is working, peer message is NOT written to PTY; real `hook` mode injects it.
    code.send_message(mint(&a2, "work")).await.unwrap();
    until(10, "a2 working", || (state(code, &a2) == "working").then_some(())).await;
    let before_work = typed(&f2).len();
    let (st, _) = over_socket(
        &sock1,
        "POST",
        "/v1/send",
        Some(json!({"to": a2, "text": "mid-turn hook msg"})),
    )
    .await;
    assert_eq!(st, 200);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(typed(&f2).len(), before_work, "must not paste into PTY while working");
    let hook_out = tokio::task::spawn_blocking({
        let sock2 = sock2.clone();
        let mcp = real_mcp.clone();
        move || {
            let out = std::process::Command::new("python3")
                .arg(&mcp)
                .arg("hook")
                .env("JARDIN_SOCK", &sock2)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(out.status.success());
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        }
    })
    .await
    .unwrap();
    let injected = hook_out["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(injected.contains("mid-turn hook msg") && injected.contains("another agy agent"));
    assert_eq!(code.summary(&a2).unwrap()["links"][0]["waiting_in"], 0);

    // 5. Real `drive` + `colab` disabled on a2's socket return 403/404.
    assert_eq!(over_socket(&sock2, "GET", "/v1/token/drive", None).await.0, 404);
    assert_eq!(over_socket(&sock2, "GET", "/v1/token/colab", None).await.0, 404);

    // 6. Toggle drive, colab, and sessions OFF on a1 -> configs, hooks, allow rules, guard, socket cleaned up.
    code.stop(&a1, "Stopped by you").await;
    code.stop(&a2, "Stopped by you").await;
    code.update_with(
        &a1,
        None,
        Some(false),
        Some(false),
        None,
        Some(false),
        None,
        None,
    )
    .unwrap();
    code.start(&a1, 120, 36).await.unwrap();
    let mcp: Value = until(10, "mcp_config updated", || {
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(f1.join("state/gemini/config/mcp_config.json")).ok()?,
        )
        .ok()?;
        (v["mcpServers"].as_object()?.is_empty()).then_some(v)
    })
    .await;
    assert_eq!(mcp["mcpServers"], json!({}));
    let hooks: Value = serde_json::from_str(
        &std::fs::read_to_string(f1.join("state/gemini/config/hooks.json")).unwrap(),
    )
    .unwrap();
    assert!(hooks.get("jardin-sessions").is_none(), "{hooks}");
    let settings: Value = serde_json::from_str(
        &std::fs::read_to_string(f1.join("state/gemini/antigravity-cli/settings.json"))
            .unwrap(),
    )
    .unwrap();
    assert!(settings.get("permissions").is_none(), "{settings}");
    assert_eq!(code.guard_state(&a1)["colab"], false);
    assert_eq!(code.guard_state(&a1)["drive"].as_bool().unwrap_or(false), false);
    assert_eq!(over_socket(&sock1, "GET", "/v1/peers", None).await.0, 404);
    assert_eq!(over_socket(&sock1, "GET", "/v1/token/drive", None).await.0, 404);
    code.stop(&a1, "Stopped by you").await;
}

#[tokio::test]
async fn an_unchecked_agy_is_refused() {
    let w = world(false);
    let code = &w.code;
    code.import_account(&signin_folder(&w.root).to_string_lossy(), None, "", None)
        .unwrap();
    code.create_project("proj", "", &[]).unwrap();
    let s = code
        .create("", &[], false, false, Some("proj"), None, "agy")
        .unwrap();
    let e = code
        .start(s["id"].as_str().unwrap(), 120, 36)
        .await
        .unwrap_err();
    assert!(
        e.detail
            .contains("isn't the build the telemetry guard was checked against"),
        "{}",
        e.detail
    );
}
