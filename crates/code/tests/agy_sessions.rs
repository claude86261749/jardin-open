//! agy code sessions end to end: a fake agy (a script drawing agy's screens and writing agy's
//! log) in a real terminal, behind the real guard. Ported from the Python server's
//! tests/test_code.py, plus checks for what the port changed.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use jardin_code::repos::Repos;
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
    fn path(&self, name: &str) -> ApiResult<PathBuf> {
        Err(jardin_core::ApiError::bad_request(format!(
            "No repository {name}"
        )))
    }
    fn default_branch(&self, _: &str) -> ApiResult<String> {
        Ok("main".into())
    }
    fn clone_repo(
        &self,
        _: &str,
        _: &Path,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> ApiResult<String> {
        unreachable!()
    }
    fn import_session_branch(&self, _: &str, _: &Path, _: &str, _: &str) -> ApiResult<()> {
        Ok(())
    }
    fn open_pr(&self, _: &str, _: &str, _: &str, _: &str, _: &str, _: &str) -> ApiResult<Value> {
        Ok(Value::Null)
    }
    fn prs(&self) -> ApiResult<Vec<Value>> {
        Ok(Vec::new())
    }
    fn request_merge(&self, _: i64, _: &str, _: &str) -> ApiResult<Value> {
        Ok(Value::Null)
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
    ("AGY_CWD", "AGY_PR_DIR", "AGY_GUARD_SOCK", "AGY_GUARD_CA", "JARDIN_AGY_BIN", "JARDIN_NIX_DAEMON", "AGY_COLAB_CREDS")}))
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
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let launcher = root.join("fake-agy-sandbox");
    let python = which::which("python3").expect("python3 for the fake agy");
    std::fs::write(&launcher, format!("#!{}\n{FAKE_AGY}", python.display())).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let agy = root.join("agy");
    std::fs::write(&agy, "not really agy").unwrap();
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
        agy_bin: Some(agy),
        pi_bin: None,
        agy_launcher: launcher.to_string_lossy().into_owned(),
        pi_launcher: "jardin-pi-sandbox-not-here".into(),
        testing_trust_agy_sha256: trust.then_some(sha),
        alarm_min_every: 1.0,
    };
    let db = jardin_store::Db::open(&data.join("state.db")).unwrap();
    let config = Arc::new(StaticConfig(
        json!({"code_max_running": 1, "code_nix_daemon": true,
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
    assert_eq!(declared["mcp"], json!(["colab"]));
    let gemini = std::fs::read_to_string(folder.join("workspace/GEMINI.md")).unwrap();
    assert!(
        gemini.contains("pr open --repo NAME")
            && gemini.contains("project folder is not a git repository")
    );
    assert!(
        gemini.contains("who then merges it in the app or declines"),
        "the agent is told a merge waits for you"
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
    assert!(settings.get("permissions").is_none(), "{settings}");
    assert_eq!(settings["trustedWorkspaces"], json!([project]));
    code.stop(&sid, "Stopped by you").await;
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
