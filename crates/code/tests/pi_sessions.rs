//! Code sessions end to end with a fake pi (a script in a real terminal) and fake repositories:
//! accounts, projects, what a session declares, input written whole and recorded, inputs the
//! agent got that nobody sent, pull request intake, and symlinks the agent plants.

use std::os::unix::fs::{PermissionsExt, symlink};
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

/// Inputs as a person makes them in the UI (the server's terminal WebSocket does this).
fn minter() -> &'static IntentMinter {
    static M: OnceLock<IntentMinter> = OnceLock::new();
    M.get_or_init(|| IntentMinter::take().expect("the test process's minter"))
}

#[derive(Default)]
struct FakeRepos;

impl Repos for FakeRepos {
    fn info(&self, name: &str, _: &Path) -> ApiResult<RepoInfo> {
        if name == "demo" {
            Ok(RepoInfo {
                default_branch: "main".into(),
                slug: "owner/demo".into(),
            })
        } else {
            Err(jardin_core::ApiError::bad_request(format!(
                "No repository {name}"
            )))
        }
    }
    fn clone_repo(
        &self,
        name: &str,
        _: &Path,
        dest: &Path,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> ApiResult<Cloned> {
        if name != "demo" {
            return Err(jardin_core::ApiError::bad_request(format!(
                "No repository {name}"
            )));
        }
        std::fs::create_dir_all(dest.join(".git")).unwrap();
        Ok(Cloned {
            base_sha: "0123abcd".into(),
            slug: "owner/demo".into(),
        })
    }
}

/// A fake pi: in a raw terminal like pi's, with bracketed paste on; writes pi's session file and
/// its extension's live file; records every message it gets. "please inject" makes it add a user
/// message nobody sent (as a pi extension could).
const FAKE_PI: &str = r#"
import json, os, re, sys, time, uuid, tty
s = os.environ["PI_SESSION"]
open(os.path.join(s, "fake-env.json"), "w").write(json.dumps({k: os.environ.get(k) for k in
    ("JARDIN_PI_PORTS", "JARDIN_NIX_DAEMON", "PI_AGENT_DIR", "PI_LIVE_EXT", "AGY_CWD",
     "JARDIN_SOCK", "JARDIN_GITCONFIG", "JARDIN_TMP_DIR", "PI_SESSIONS_EXT", "JARDIN_GOOGLE",
     "JARDIN_GOOGLE_DRIVE_ACCESS", "PI_GOOGLE_EXT", "PI_EXA_EXT", "EXA_API_KEY")}))
# As pi's Google extension does: access tokens from the session's socket, for each service on.
if os.environ.get("JARDIN_GOOGLE"):
    import socket
    got = {}
    for svc in ("drive", "colab", "gmail"):
        c = socket.socket(socket.AF_UNIX); c.connect(os.environ["JARDIN_SOCK"])
        c.sendall(("GET /v1/token/%s HTTP/1.1\r\nHost: jardin\r\nConnection: close\r\n\r\n" % svc).encode())
        data = b""
        while True:
            part = c.recv(65536)
            if not part:
                break
            data += part
        head, _, body = data.partition(b"\r\n\r\n")
        got[svc] = {"status": int(head.split()[1]), "body": json.loads(body or b"null")}
    open(os.path.join(s, "fake-google.json"), "w").write(json.dumps(got))
open(os.path.join(s, "fake-args.json"), "w").write(json.dumps(sys.argv[1:]))
sessions = os.path.join(s, "state/pi-sessions"); live = os.path.join(s, "state/pi-live/live.json")
sid = "01a2896a-38b6-7491-bb47-" + uuid.uuid4().hex[:12]
f = os.path.join(sessions, time.strftime("%Y-%m-%dT%H-%M-%S-000Z_") + sid + ".jsonl")
last = [None]
def iso(t):
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + ".%03dZ" % int(t % 1 * 1000)
def put(**e):
    t = time.time()
    if not os.path.exists(f):
        open(f, "a").write(json.dumps({"type": "session", "version": 3, "id": sid, "timestamp": iso(t), "cwd": os.getcwd()}) + "\n")
    e.setdefault("id", uuid.uuid4().hex[:8]); e["parentId"] = last[0]; e["timestamp"] = iso(t)
    last[0] = e["id"]
    open(f, "a").write(json.dumps(e) + "\n")
def state(st):
    open(live + ".tmp", "w").write(json.dumps({"v": 1, "sessionFile": "/home/pi/.pi/sessions/" + os.path.basename(f),
        "sessionId": sid, "state": st, "model": "fake/fake-1", "message": None, "tools": []}))
    os.replace(live + ".tmp", live)
def user(text):
    put(type="message", message={"role": "user", "content": [{"type": "text", "text": text}], "timestamp": int(time.time() * 1000)})
state("idle")
tty.setraw(0)
sys.stdout.write("\x1b[?2004h pi ready\r\n"); sys.stdout.flush()
buf = b""
while True:
    c = os.read(0, 65536)
    if not c:
        break
    buf += c
    # Esc on its own is a key pi handles, not part of a message.
    buf = re.sub(rb"\x1b(?!\[)", b"", buf)
    if not buf.endswith(b"\r") or buf.count(b"\x1b[200~") != buf.count(b"\x1b[201~"):
        continue
    text = buf[:-1].replace(b"\x1b[200~", b"").replace(b"\x1b[201~", b"").decode()
    buf = b""
    with open(os.path.join(s, "fake-input.jsonl"), "a") as out:
        out.write(json.dumps({"len": len(text), "text": text}) + "\n")
    if text == "please inject":
        for i in range(110):
            put(type="message", id="reply%d" % i, message={"role":"assistant", "content":[{"type":"text", "text":"reply %d" % i}]})
    user(text)
    if text == "please inject":
        user("continue on your own")
    put(type="message", message={"role": "assistant", "content": [{"type": "text", "text": "ok"}],
        "provider": "fake", "model": "fake-1", "stopReason": "stop", "timestamp": int(time.time() * 1000)})
    sys.stdout.write("answered\r\n"); sys.stdout.flush()
"#;

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    code: Arc<Code>,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let launcher = root.join("fake-pi-sandbox");
    let python = which::which("python3").expect("python3 for the fake pi");
    std::fs::write(&launcher, format!("#!{}\n{FAKE_PI}", python.display())).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(root.join("pi"), "not really pi").unwrap();
    std::fs::write(root.join("pi_live.ts"), "// the extension").unwrap();
    std::fs::write(root.join("pi_sessions.ts"), "// connected sessions").unwrap();
    std::fs::write(root.join("pi_exa.ts"), "// exa search").unwrap();
    std::fs::write(root.join("pi_background.ts"), "// background tools").unwrap();
    std::fs::write(root.join("agy_jardin_mcp.py"), "# agy mcp").unwrap();
    let opts = CodeOptions {
        data: data.clone(),
        pi_live_ext: root.join("pi_live.ts"),
        pi_google_ext: root.join("pi_google.ts"),
        pi_sessions_ext: root.join("pi_sessions.ts"),
        pi_exa_ext: root.join("pi_exa.ts"),
        pi_background_ext: root.join("pi_background.ts"),
        agy_mcp: root.join("agy_jardin_mcp.py"),
        project_roots: vec![data.join("projects")],
        agy_bin: None,
        pi_bin: Some(root.join("pi")),
        agy_launcher: "jardin-agy-sandbox-not-here".into(),
        pi_launcher: launcher.to_string_lossy().into_owned(),
        testing_trust_agy_sha256: None,
        alarm_min_every: 1.0,
    };
    let db = jardin_store::Db::open(&data.join("state.db")).unwrap();
    let config = Arc::new(StaticConfig(
        json!({"code_max_running": 2, "code_nix_daemon": false}),
    ));
    let repos = Arc::new(FakeRepos::default());
    let code = Code::new(db, UiHub::new(), config, repos, opts).unwrap();
    World {
        _tmp: tmp,
        root,
        code,
    }
}

/// A pi configuration the way pi leaves one, with a sign-in.
fn pi_folder(root: &Path) -> PathBuf {
    let d = root.join("my-project/.pi/agent");
    std::fs::create_dir_all(d.join("sessions")).unwrap();
    std::fs::write(
        d.join("auth.json"),
        r#"{"anthropic": {"type": "api_key", "key": "sk-secret-value"}}"#,
    )
    .unwrap();
    std::fs::write(
        d.join("settings.json"),
        r#"{"defaultProvider": "anthropic", "defaultModel": "claude"}"#,
    )
    .unwrap();
    std::fs::write(d.join("sessions/old.jsonl"), "{}").unwrap();
    root.join("my-project")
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

fn inputs_seen(folder: &Path) -> Vec<Value> {
    std::fs::read_to_string(folder.join("fake-input.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pi_session_from_start_to_stop() {
    let w = world();
    let code = &w.code;

    // Accounts: a pi configuration copied in; its secrets never in what the account says.
    let acct = code
        .import_account(
            &pi_folder(&w.root).to_string_lossy(),
            None,
            "Mine",
            Some("pi"),
        )
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    assert_eq!(acct["kind"], "pi");
    assert_eq!(acct["providers"], json!(["anthropic"]));
    assert_eq!(acct["model"], "anthropic/claude");
    assert!(
        !acct.to_string().contains("sk-secret-value"),
        "no secret in the account's JSON"
    );
    assert!(
        !code
            .accounts
            .pi_dir(&aid)
            .unwrap()
            .join("sessions")
            .exists(),
        "its conversations aren't copied"
    );
    // Ports on this computer its sessions may reach: only what you set.
    let acct = code
        .update_account(&aid, &json!({"local_ports": [11434, 8080, 11434]}))
        .unwrap();
    assert_eq!(acct["local_ports"], json!([8080, 11434]));
    assert!(
        code.update_account(&aid, &json!({"local_ports": [70000]}))
            .is_err()
    );

    // A project and a session in it.
    assert!(
        code.create("t", &[], false, false, None, Some(&aid), "pi")
            .is_err(),
        "a session needs a project"
    );
    code.create_project("proj", "", &[json!("demo")]).unwrap();
    // Colab and Drive need a Google sign-in (this server has none).
    for (colab, drive) in [(true, false), (false, true)] {
        let e = code
            .create("", &[], colab, drive, Some("proj"), Some(&aid), "pi")
            .unwrap_err();
        assert!(e.detail.contains("no Google sign-in"), "{}", e.detail);
    }
    let s = code
        .create(
            "",
            &[json!({"name": "demo"})],
            false,
            false,
            Some("proj"),
            Some(&aid),
            "pi",
        )
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(s["colab"], 0);
    assert_eq!(s["drive"], 0);
    assert_eq!(s["declared"]["google"], json!([]));
    assert_eq!(s["declared"]["mcp"], json!([]));
    let d = &s["declared"];
    assert_eq!(d["agent"], "pi");
    assert_eq!(d["skip_permissions"], true);
    assert_eq!(d["network"], "internet");
    assert_eq!(d["local_ports"], json!([8080, 11434]));
    assert_eq!(d["nix_daemon"], false);
    assert_eq!(d["instructions_file"], "AGENTS.md");

    // Exa's key is stored with Jardin (Settings › Code), never shown in summaries, and passed to
    // the pi session in its environment.
    let exa_key = "exa-test-key-123";
    assert!(code.set_exa_key(exa_key).unwrap());
    assert!(code.exa_configured());
    assert!(!code.overview().to_string().contains(exa_key));
    assert!(!code.summary(&sid).unwrap().to_string().contains(exa_key));

    // A real project clone occupies the mount point. Unrelated data must not be
    // hidden; a matching clone must be allowed and left intact.
    let project_repo = w.root.join("data/projects/proj/demo");
    std::fs::create_dir_all(&project_repo).unwrap();
    std::fs::write(project_repo.join("keep"), "project").unwrap();
    let git = |args: &[&str]| {
        assert!(std::process::Command::new("git").current_dir(&project_repo)
            .args(args).status().unwrap().success());
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["remote", "add", "origin", "https://github.com/owner/other.git"]);
    assert!(code.start(&sid, 120, 36).await.is_err());
    git(&["remote", "set-url", "origin", "https://github.com/owner/demo.git"]);

    // Started (only because we ask), told its working folder, ports, and that Nix is off.
    code.start(&sid, 120, 36).await.unwrap();
    let folder = w.root.join("data/code/sessions").join(&sid);
    let env: Value = until(10, "the fake pi's env", || {
        std::fs::read_to_string(folder.join("fake-env.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    assert_eq!(env["JARDIN_PI_PORTS"], "8080,11434");
    assert_eq!(env["JARDIN_NIX_DAEMON"], "0");
    // Its own socket to the server, for messages with connected sessions; no Google unless on.
    assert_eq!(
        env["JARDIN_SOCK"],
        json!(folder.join("jardin.sock").to_string_lossy())
    );
    assert_eq!(
        env["PI_SESSIONS_EXT"],
        json!(w.root.join("pi_sessions.ts").to_string_lossy())
    );
    assert_eq!(
        env["PI_EXA_EXT"],
        json!(w.root.join("pi_exa.ts").to_string_lossy())
    );
    assert_eq!(env["EXA_API_KEY"], exa_key);
    assert_eq!(env["JARDIN_GOOGLE"], Value::Null);
    assert!(
        env["JARDIN_GITCONFIG"]
            .as_str()
            .unwrap()
            .ends_with("gitconfig")
    );
    assert!(env["AGY_CWD"].as_str().unwrap().ends_with("projects/proj"));
    assert_eq!(std::fs::read_to_string(project_repo.join("keep")).unwrap(), "project");
    assert!(std::fs::read_to_string(folder.join("mounts.tsv")).unwrap().contains("/workspace/demo\t"));
    let tmp = folder.join("tmp");
    assert_eq!(env["JARDIN_TMP_DIR"], json!(tmp.to_string_lossy()));
    assert!(
        tmp.join("runtime").is_dir(),
        "the sandbox's /tmp/runtime exists"
    );

    // Dropped files go into the session's own /tmp (host folder mounted at /tmp), under a safe
    // name; a taken name gets a suffix; a symlink there is not followed.
    let saved = code
        .put_sandbox_file(&sid, "../../Report.pdf", b"pdf-bytes")
        .unwrap();
    assert_eq!(
        saved,
        json!({"name": "Report.pdf", "path": "/tmp/Report.pdf", "bytes": 9})
    );
    assert_eq!(std::fs::read(tmp.join("Report.pdf")).unwrap(), b"pdf-bytes");
    let again = code.put_sandbox_file(&sid, "Report.pdf", b"two").unwrap();
    assert_eq!(again["name"], "Report-1.pdf");
    assert_eq!(std::fs::read(tmp.join("Report-1.pdf")).unwrap(), b"two");
    let outside = w.root.join("outside.txt");
    std::fs::write(&outside, b"keep").unwrap();
    symlink(&outside, tmp.join("planted.txt")).unwrap();
    let planted = code.put_sandbox_file(&sid, "planted.txt", b"new").unwrap();
    assert_eq!(planted["name"], "planted-1.txt");
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    assert_eq!(std::fs::read(tmp.join("planted-1.txt")).unwrap(), b"new");
    assert!(code.put_sandbox_file(&sid, "empty.txt", b"").is_err());

    until(15, "pi idle", || {
        (code.summary(&sid).unwrap()["screen"]["state"] == "idle").then_some(())
    })
    .await;
    // pi's terminal switched bracketed paste on before we send.
    tokio::time::sleep(Duration::from_millis(500)).await;

    // A message: pasted whole, control characters gone, then Enter; recorded in the ledger.
    let mint = |class, text: &str| minter().mint(&sid, class, text.as_bytes().to_vec(), "ui-test");
    code.send_message(mint(InputClass::Message, "fix the\x1b[31m tests\nplease"))
        .await
        .unwrap();
    let got = until(10, "the message", || {
        inputs_seen(&folder).into_iter().next()
    })
    .await;
    assert_eq!(
        got["text"], "fix the[31m tests\nplease",
        "no control characters reach the agent"
    );

    // A long message arrives whole (the old server dropped what didn't fit in one write).
    let long: String = "0123456789".repeat(20_000);
    code.send_message(mint(InputClass::Message, &long))
        .await
        .unwrap();
    let got = until(15, "the long message", || {
        inputs_seen(&folder).into_iter().nth(1)
    })
    .await;
    assert_eq!(got["len"], 200_000);

    // A message for another session is refused; so is input that isn't a message.
    let other = minter().mint("ffffffff", InputClass::Message, b"x".to_vec(), "ui-test");
    assert!(code.send_message(other).await.is_err());
    assert!(
        code.send_message(mint(InputClass::Keys, "ls\r"))
            .await
            .is_err()
    );

    // The ledger: what was written, by whom; keys never previewed.
    code.submit(mint(InputClass::Keys, "\x1b")).await.unwrap();
    let inputs = code.inputs(&sid, 50).unwrap();
    let entries = inputs["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["class"], "keys");
    assert_eq!(entries[0]["preview"], "");
    assert_eq!(entries[2]["class"], "message");
    assert_eq!(entries[2]["client"], "ui-test");
    assert_eq!(inputs["intact"], true);

    // Everything pi recorded so far was sent by us: nothing unmatched.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(
        code.summary(&sid).unwrap()["unmatched_inputs"],
        0,
        "{}",
        code.inputs(&sid, 50).unwrap()
    );
    // Something types into pi that nobody sent (an extension of its own): it shows.
    code.send_message(mint(InputClass::Message, "please inject"))
        .await
        .unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(15);
    while code.summary(&sid).unwrap()["unmatched_inputs"] != 1 {
        assert!(
            std::time::Instant::now() < end,
            "the injected input didn't show: {} / chat: {}",
            code.inputs(&sid, 50).unwrap(),
            code.chat(&sid).unwrap()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let unmatched = code.inputs(&sid, 50).unwrap()["unmatched"].clone();
    assert_eq!(unmatched[0]["text"], "continue on your own");

    // The chat view reads pi's file.
    let chat = code.chat(&sid).unwrap();
    assert_eq!(chat["agent"], "pi");
    assert!(
        chat["steps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s.to_string().contains("please inject"))
    );

    // WebSocket initial and reconnect snapshots have the same bounded window as HTTP.
    let live = code.attach_client(&sid).unwrap().steps.unwrap();
    code.detach_client(&sid);
    assert_eq!(live["steps"].as_array().unwrap().len(), 30);
    assert_eq!(live["steps"][0]["id"], chat["steps"][0]["id"]);
    let mut older = Vec::new();
    let mut cursor = live["before"].as_str().map(str::to_string);
    let mut prev_seq = live["steps"][0]["seq"].as_i64().unwrap();
    while let Some(before) = cursor {
        let page = code
            .chat_page(&sid, Some(&before), live["conversation"].as_str())
            .unwrap();
        let steps = page["steps"].as_array().unwrap();
        let last_seq = steps.last().unwrap()["seq"].as_i64().unwrap();
        assert!(last_seq < prev_seq);
        prev_seq = steps[0]["seq"].as_i64().unwrap();
        older.extend(steps.clone());
        cursor = page["before"].as_str().map(str::to_string);
    }
    assert!(older.iter().any(|e| e["id"] == "reply0"));
    assert!(older.last().unwrap()["seq"].as_i64() < live["steps"][0]["seq"].as_i64());
    assert!(
        code.chat_page(&sid, live["before"].as_str(), Some("other"))
            .is_err()
    );

    // Stopped because we ask; the ledger stays intact and the sandbox /tmp is cleared.
    code.stop(&sid, "Stopped by you").await;
    assert!(
        !tmp.exists(),
        "the sandbox's /tmp goes when the session stops"
    );
    assert!(
        code.put_sandbox_file(&sid, "late.txt", b"late").is_err(),
        "nothing uploads to a stopped session"
    );
    let s = code.summary(&sid).unwrap();
    assert_eq!(s["state"], "stopped");
    assert_eq!(s["detail"], "Stopped by you");
    assert_eq!(s["running"], false);
    assert_eq!(code.inputs(&sid, 50).unwrap()["intact"], true);
    assert!(
        code.send_message(mint(InputClass::Message, "hello"))
            .await
            .is_err(),
        "nothing goes to a stopped session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn symlinks_the_agent_plants_are_not_followed() {
    let w = world();
    let code = &w.code;
    let acct = code
        .import_account(&pi_folder(&w.root).to_string_lossy(), None, "", Some("pi"))
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();
    let s = code
        .create(
            "",
            &[json!({"name": "demo"})],
            false,
            false,
            Some("proj"),
            Some(&aid),
            "pi",
        )
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    let secret = w.root.join("id_ed25519");
    std::fs::write(&secret, "PRIVATE KEY").unwrap();

    // The project's AGENTS.md pointing at a private key: not read into the session's own
    // instructions, and the session doesn't start until it's moved.
    let project = w.root.join("data/projects/proj");
    symlink(&secret, project.join("AGENTS.md")).unwrap();
    let e = code.start(&sid, 120, 36).await.unwrap_err();
    assert!(e.detail.contains("isn't a file: move it"), "{}", e.detail);
    let mine = std::fs::read_to_string(
        w.root
            .join("data/code/sessions")
            .join(&sid)
            .join("workspace/AGENTS.md"),
    )
    .unwrap();
    assert!(
        !mine.contains("PRIVATE KEY"),
        "the key never reaches the agent's instructions"
    );
    std::fs::remove_file(project.join("AGENTS.md")).unwrap();

    // A repository's folder in the project that is a symlink: refused, not mounted over. (The
    // refused start above already made the empty mount point; the agent swaps it.)
    let _ = std::fs::remove_dir(project.join("demo"));
    symlink(&w.root, project.join("demo")).unwrap();
    let e = code.start(&sid, 120, 36).await.unwrap_err();
    assert!(e.detail.contains("has a file named demo"), "{}", e.detail);
    std::fs::remove_file(project.join("demo")).unwrap();

    // An image path that leaves the project, or goes through a symlink: refused.
    std::fs::write(project.join("plot.png"), b"\x89PNG").unwrap();
    assert!(code.image(&sid, "plot.png").is_ok());
    assert!(code.image(&sid, "../../id_ed25519.png").is_err());
    symlink(&secret, project.join("key.png")).unwrap();
    assert!(code.image(&sid, "key.png").is_err());

    // A linked file in the project folder is downloadable; escapes and symlinks are refused.
    std::fs::write(project.join("blue-kiln-fixed.zip"), b"ZIPBYTES").unwrap();
    let (mut f, size, name) = code.session_file(&sid, "blue-kiln-fixed.zip").unwrap();
    assert_eq!((size, name.as_str()), (8, "blue-kiln-fixed.zip"));
    let mut got = String::new();
    std::io::Read::read_to_string(&mut f, &mut got).unwrap();
    assert_eq!(got, "ZIPBYTES");
    assert!(code.session_file(&sid, "../blue-kiln-fixed.zip").is_err());
    assert!(code.session_file(&sid, "key.png").is_err());

    // pi's account folder is its sessions' to write: a symlinked auth.json isn't read.
    let pi_dir = code.accounts.pi_dir(&aid).unwrap();
    std::fs::remove_file(pi_dir.join("auth.json")).unwrap();
    std::fs::write(w.root.join("other.json"), r#"{"leaked-provider": {}}"#).unwrap();
    symlink(w.root.join("other.json"), pi_dir.join("auth.json")).unwrap();
    let acct = code.accounts.account(&aid, false).unwrap();
    assert!(!acct.to_string().contains("leaked-provider"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_session_resolves_its_repository_slug_on_start() {
    let w = world();
    let code = &w.code;
    let acct = code
        .import_account(&pi_folder(&w.root).to_string_lossy(), None, "", Some("pi"))
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();
    let s = code
        .create(
            "",
            &[json!({"name": "demo"})],
            false,
            false,
            Some("proj"),
            Some(&aid),
            "pi",
        )
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(s["repos"][0]["slug"], "owner/demo");

    // Simulate a row saved before slugs were recorded, and the existing project clone.
    let project = w.root.join("data/projects/proj");
    let clone = project.join("demo");
    std::fs::create_dir_all(&clone).unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/owner/demo.git",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(&clone)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let mut repos = s["repos"].clone();
    repos[0]["slug"] = json!("");
    jardin_code::db::set(
        &jardin_store::Db::open(&w.root.join("data/state.db")).unwrap(),
        &sid,
        &[("repos", Value::String(repos.to_string()))],
    )
    .unwrap();

    code.start(&sid, 120, 36).await.unwrap();
    let fresh = code.summary(&sid).unwrap();
    assert_eq!(fresh["repos"][0]["slug"], "owner/demo");
    assert_eq!(fresh["running"], true);
    code.stop(&sid, "done").await;
}

/// A pi session, started and idle, with its folder.
async fn running_pi(w: &World) -> (String, PathBuf) {
    let code = &w.code;
    let acct = code
        .import_account(
            &pi_folder(&w.root).to_string_lossy(),
            None,
            "Mine",
            Some("pi"),
        )
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();
    let s = code
        .create("", &[], false, false, Some("proj"), Some(&aid), "pi")
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    code.start(&sid, 120, 36).await.unwrap();
    until(15, "pi idle", || {
        (code.summary(&sid).unwrap()["screen"]["state"] == "idle").then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await; // bracketed paste on
    let folder = w.root.join("data/code/sessions").join(&sid);
    (sid, folder)
}

fn alarm_texts(folder: &Path) -> Vec<String> {
    inputs_seen(folder)
        .into_iter()
        .filter_map(|i| i["text"].as_str().map(str::to_string))
        .filter(|t| t.starts_with("[Automatic alarm from Jardin"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alarms_type_what_you_set_at_your_times() {
    let w = world();
    let code = &w.code;
    let (sid, folder) = running_pi(&w).await;
    let set = |text: &str| {
        minter().mint(
            &sid,
            InputClass::AlarmSet,
            text.as_bytes().to_vec(),
            "ui-test",
        )
    };

    // Refused: no message, too soon or too far, bad repeat count, another kind of input, another session.
    assert!(code.set_alarm(set("  "), 2.0, true, None).is_err());
    assert!(code.set_alarm(set("x"), 0.5, true, None).is_err());
    assert!(code.set_alarm(set("x"), 8.0 * 86400.0, true, None).is_err());
    assert!(code.set_alarm(set("x"), 2.0, true, Some(0)).is_err());
    assert!(code.set_alarm(set("x"), 2.0, true, Some(10_001)).is_err());
    assert!(
        code.set_alarm(
            minter().mint(&sid, InputClass::Message, b"x".to_vec(), "ui-test"),
            2.0,
            true,
            None,
        )
        .is_err()
    );
    assert!(
        code.set_alarm(
            minter().mint("ffffffff", InputClass::AlarmSet, b"x".to_vec(), "ui-test"),
            2.0,
            true,
            None,
        )
        .is_err()
    );

    // A recurring alarm: pi gets the preamble and the message, again and again; each firing is
    // in the ledger, pointing at the line that set it, and none is taken for input nobody sent.
    let a = code.set_alarm(set("check the build"), 2.0, true, None).unwrap();
    let aid = a["id"].as_str().unwrap().to_string();
    assert_eq!(
        (a["state"].as_str(), a["recurring"].as_bool()),
        (Some("on"), Some(true))
    );
    let got = until(15, "two firings", || {
        let t = alarm_texts(&folder);
        (t.len() >= 2).then_some(t)
    })
    .await;
    assert!(
        got[0].ends_with("; repeats every 2 seconds; not typed just now] check the build"),
        "{}",
        got[0]
    );
    let ledger = code.inputs(&sid, 50).unwrap();
    let entries = ledger["entries"].as_array().unwrap().clone();
    let set_line = entries.iter().find(|e| e["class"] == "alarm_set").unwrap();
    let seq = set_line["seq"].as_u64().unwrap();
    assert_eq!(set_line["len"], 0, "setting it typed nothing");
    assert_eq!(set_line["alarm"]["text"], "check the build");
    assert!(
        entries
            .iter()
            .filter(|e| e["class"] == "alarm")
            .all(|e| e["alarm_of"] == seq),
        "{ledger}"
    );
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(
        code.summary(&sid).unwrap()["unmatched_inputs"],
        0,
        "alarms are yours: {}",
        code.inputs(&sid, 50).unwrap()
    );
    assert_eq!(code.inputs(&sid, 50).unwrap()["intact"], true);

    // Turned off: no more (a firing being typed as you turn it off may still land).
    code.alarm_off(&sid, &aid).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let n = alarm_texts(&folder).len();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(alarm_texts(&folder).len(), n, "off means off");
    assert!(code.alarm_off(&sid, "nosuchid").is_err());

    // Once: it fires one time, then it's done.
    let once = code.set_alarm(set("once only"), 1.0, false, None).unwrap();
    until(10, "the one-time alarm", || {
        alarm_texts(&folder)
            .iter()
            .any(|t| t.ends_with("] once only"))
            .then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        alarm_texts(&folder)
            .iter()
            .filter(|t| t.ends_with("] once only"))
            .count(),
        1
    );
    let alarms = code.summary(&sid).unwrap()["alarms"].clone();
    let o = alarms
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == once["id"])
        .unwrap();
    assert_eq!(
        (o["state"].as_str(), o["fired"].as_i64()),
        (Some("done"), Some(1))
    );

    // Bounded repeat count: fires exactly 2 times, then stops as done.
    let twice = code.set_alarm(set("twice only"), 1.0, true, Some(2)).unwrap();
    assert_eq!(
        (twice["recurring"].as_bool(), twice["max_fires"].as_u64()),
        (Some(true), Some(2))
    );
    until(12, "two firings of bounded alarm", || {
        let count = alarm_texts(&folder)
            .iter()
            .filter(|t| t.ends_with("; repeats every 1 seconds, 2 times; not typed just now] twice only"))
            .count();
        (count >= 2).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        alarm_texts(&folder)
            .iter()
            .filter(|t| t.ends_with("] twice only"))
            .count(),
        2,
        "bounded alarm stops after its repeat count"
    );
    let alarms = code.summary(&sid).unwrap()["alarms"].clone();
    let tw = alarms
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == twice["id"])
        .unwrap();
    assert_eq!(
        (tw["state"].as_str(), tw["fired"].as_i64(), tw["max_fires"].as_u64()),
        (Some("done"), Some(2), Some(2))
    );

    // Its line in the ledger changed: the alarm is turned off, and types nothing.
    let tampered = code.set_alarm(set("original words"), 3.0, true, None).unwrap();
    let path = folder.join("inputs.jsonl");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("original words", "other words");
    std::fs::write(&path, text).unwrap();
    until(10, "the tampered alarm refused", || {
        let a = code.summary(&sid).unwrap()["alarms"].clone();
        a.as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == tampered["id"] && x["state"] == "refused")
            .cloned()
    })
    .await;
    assert!(
        !alarm_texts(&folder)
            .iter()
            .any(|t| t.contains("other words") || t.contains("original words")),
        "nothing typed from a changed line"
    );

    // Only while it runs: stopped through its time, the time is skipped, and it goes on after.
    std::fs::write(&path, "").unwrap(); // a fresh ledger, for the rest
    code.stop(&sid, "Stopped by you").await;
    code.start(&sid, 120, 36).await.unwrap();
    until(15, "pi idle again", || {
        (code.summary(&sid).unwrap()["screen"]["state"] == "idle").then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let later = code.set_alarm(set("while stopped"), 2.0, true, None).unwrap();
    code.stop(&sid, "Stopped by you").await;
    assert!(
        code.set_alarm(set("x"), 2.0, true, None).is_err(),
        "set only while it runs"
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    code.start(&sid, 120, 36).await.unwrap();
    let skipped = until(10, "the skipped time noted", || {
        let a = code.summary(&sid).unwrap()["alarms"].clone();
        a.as_array()
            .unwrap()
            .iter()
            .find(|x| {
                x["id"] == later["id"]
                    && x["note"]
                        .as_str()
                        .is_some_and(|n| n.contains("wasn't running"))
            })
            .cloned()
    })
    .await;
    assert_eq!(skipped["state"], "on", "a recurring alarm goes on");
    assert_eq!(skipped["fired"], 0);
    code.stop(&sid, "Stopped by you").await;
}

/// A stand-in for Google's token endpoint: every refresh token gets Drive's and Colab's scopes.
async fn mock_google_token_endpoint() -> String {
    use axum::routing::post;
    let n = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let app = axum::Router::new().route(
        "/token",
        post(move |body: String| {
            let n = n.clone();
            async move {
                assert!(body.contains("refresh_token=1%2F%2F0gTestRefresh"), "{body}");
                let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                axum::Json(json!({
                    "access_token": format!("ya29.session-{i}"), "expires_in": 3599, "token_type": "Bearer",
                    "scope": "https://www.googleapis.com/auth/drive https://www.googleapis.com/auth/colaboratory"
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/token")
}

/// Every regular file under `dir`, as text (lossy).
fn files_text(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        let t = e.file_type().unwrap();
        if t.is_dir() {
            files_text(&p, out);
        } else if t.is_file() {
            out.push((
                p.clone(),
                String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned(),
            ));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pi_session_with_google_gets_access_tokens_only() {
    let w = world();
    let code = &w.code;
    let acct = code
        .import_account(
            &pi_folder(&w.root).to_string_lossy(),
            None,
            "Mine",
            Some("pi"),
        )
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();
    std::fs::write(w.root.join("pi_google.ts"), "// the extension").unwrap();

    // The server's Google sign-ins, with one for Drive and Colab (connected as in the UI).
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
                r#"{"access_token":"ya29.pasted","refresh_token":"1//0gTestRefresh"}"#.into(),
            ),
            label: Some("Drive".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    code.link_google(google.clone());
    assert_eq!(
        code.google_defaults(),
        (false, false),
        "off for new sessions unless you say"
    );

    let s = code
        .create("", &[], true, true, Some("proj"), Some(&aid), "pi")
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(
        (s["colab"].clone(), s["drive"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(
        s["declared"]["google"],
        json!([{"service": "drive", "access": "full"}, {"service": "colab"}])
    );
    assert_eq!(s["declared"]["mcp"], json!(["colab"]));
    assert_eq!(s["google"], json!({"drive": true, "colab": true}));

    // Started: told where its socket is, what it has, and to load the extension.
    code.start(&sid, 120, 36).await.unwrap();
    let folder = w.root.join("data/code/sessions").join(&sid);
    let env: Value = until(10, "the fake pi's env", || {
        std::fs::read_to_string(folder.join("fake-env.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    let sock = folder.join("jardin.sock");
    assert_eq!(env["JARDIN_SOCK"], json!(sock.to_string_lossy()));
    assert_eq!(env["JARDIN_GOOGLE"], "drive,colab");
    assert_eq!(env["JARDIN_GOOGLE_DRIVE_ACCESS"], "full");
    assert_eq!(
        env["PI_GOOGLE_EXT"],
        json!(w.root.join("pi_google.ts").to_string_lossy())
    );

    // From inside: an access token for each service it has, nothing for others, no refresh token.
    let got: Value = until(10, "the tokens", || {
        std::fs::read_to_string(folder.join("fake-google.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    assert_eq!(got["drive"]["status"], 200);
    assert!(
        got["drive"]["body"]["access_token"]
            .as_str()
            .unwrap()
            .starts_with("ya29.session-")
    );
    assert_eq!(got["colab"]["status"], 200);
    assert_eq!(got["gmail"]["status"], 404);
    assert!(!got.to_string().contains("1//0gTestRefresh"));
    assert!(!got.to_string().contains("refresh_token"));

    // Stopped: the socket is gone; the log says what was handed out, without the tokens. The
    // refresh token is in no file of the session (or the project) at all.
    code.stop(&sid, "Stopped by you").await;
    assert!(!sock.exists(), "the socket closes with the session");
    let log = std::fs::read_to_string(folder.join("google.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 2, "{log}");
    assert!(!log.contains("ya29"), "{log}");
    let mut files = Vec::new();
    files_text(&folder, &mut files);
    files_text(&w.root.join("data/projects"), &mut files);
    for (p, text) in &files {
        assert!(
            !text.contains("1//0gTestRefresh"),
            "the refresh token is in {}",
            p.display()
        );
    }

    // Drive off for the session: from its next start, only Colab.
    code.update(&sid, None, None, Some(false)).unwrap();
    let _ = std::fs::remove_file(folder.join("fake-google.json"));
    code.start(&sid, 120, 36).await.unwrap();
    let got: Value = until(10, "the tokens again", || {
        std::fs::read_to_string(folder.join("fake-google.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    assert_eq!(got["drive"]["status"], 403);
    assert_eq!(got["colab"]["status"], 200);
    code.stop(&sid, "Stopped by you").await;

    // Without a sign-in any more, a session with Colab on doesn't start, and says why.
    let id = google.overview().unwrap()["credentials"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    google.remove(&id).await.unwrap();
    let e = code.start(&sid, 120, 36).await.unwrap_err();
    assert!(e.detail.contains("has no Google sign-in"), "{}", e.detail);
    assert!(!sock.exists());
    assert!(code.update(&sid, None, Some(true), None).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jardin_features_and_skills_are_per_session() {
    let w = world();
    let code = w.code.clone();
    // A GitHub service (not connected): enough to tell whether the session's socket has the
    // GitHub routes at all.
    let db = jardin_store::Db::open(&w.root.join("data/state.db")).unwrap();
    let github = jardin_github::Github::new(db, UiHub::new()).unwrap();
    code.link_github(github);
    let acct = code
        .import_account(
            &pi_folder(&w.root).to_string_lossy(),
            None,
            "Mine",
            Some("pi"),
        )
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();
    code.set_exa_key("exa-test-key").unwrap();

    // Jardin's skills: the shared library in the data folder.
    let skills_dir = w.root.join("data/skills");
    std::fs::create_dir_all(&skills_dir).unwrap();
    std::fs::write(
        skills_dir.join("echo-tutor.md"),
        "---\nname: \"echo-tutor\"\ndescription: \"For tests\"\n---\n\nSay MOCK-SKILL-ON.\n",
    )
    .unwrap();
    std::fs::write(
        skills_dir.join("other-skill.md"),
        "---\nname: \"other-skill\"\ndescription: \"Another\"\n---\n\nSay MOCK-OTHER.\n",
    )
    .unwrap();

    // A pi session with everything on and one skill.
    let s = code
        .create_with(
            "",
            &[],
            false,
            false,
            true,
            true,
            true,
            &[json!("echo-tutor")],
            Some("proj"),
            Some(&aid),
            "pi",
        )
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(
        (s["exa"].clone(), s["sessions"].clone(), s["github"].clone()),
        (json!(1), json!(1), json!(1))
    );
    assert_eq!(s["skills"], json!([{"id": "echo-tutor", "name": "echo-tutor", "description": "For tests"}]));
    assert_eq!(s["skills_fixed"], false);
    let d = &s["declared"];
    assert_eq!((d["exa"].clone(), d["sessions"].clone(), d["github"].clone()), (json!(true), json!(true), json!(true)));
    assert_eq!(d["skills"], json!([{"id": "echo-tutor", "name": "echo-tutor", "description": "For tests"}]));

    code.start(&sid, 120, 36).await.unwrap();
    let folder = w.root.join("data/code/sessions").join(&sid);
    let env: Value = until(10, "the fake pi's env", || {
        std::fs::read_to_string(folder.join("fake-env.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    assert_eq!(env["EXA_API_KEY"], "exa-test-key");
    assert!(env["PI_EXA_EXT"].as_str().unwrap().ends_with("pi_exa.ts"));
    assert!(env["PI_SESSIONS_EXT"].as_str().unwrap().ends_with("pi_sessions.ts"));
    assert!(env["JARDIN_GITCONFIG"].as_str().unwrap().ends_with("gitconfig"));
    let args: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(folder.join("fake-args.json")).unwrap())
            .unwrap();
    assert!(args.windows(2).any(|w| w == ["--skill", "/run/jardin/skills/echo-tutor/SKILL.md"]), "{args:?}");
    let snap = std::fs::read_to_string(folder.join("skills/echo-tutor/SKILL.md")).unwrap();
    assert!(snap.contains("Say MOCK-SKILL-ON."), "{snap}");
    let sock = folder.join("jardin.sock");
    assert_eq!(over_socket(&sock, "GET", "/github/prs", None).await.0, 200, "GitHub routes are on the socket");
    code.stop(&sid, "Stopped by you").await;

    // The snapshot stays even when the library's skill changes, and the choice is fixed once the
    // session has started.
    std::fs::write(
        skills_dir.join("echo-tutor.md"),
        "---\nname: \"echo-tutor\"\ndescription: \"For tests\"\n---\n\nSay CHANGED.\n",
    )
    .unwrap();
    let e = code
        .update_with(&sid, None, None, None, None, None, None, Some(&[json!("other-skill")]))
        .unwrap_err();
    assert!(e.detail.contains("Skills are chosen when a session starts"), "{}", e.detail);
    code.start(&sid, 120, 36).await.unwrap();
    let snap = std::fs::read_to_string(folder.join("skills/echo-tutor/SKILL.md")).unwrap();
    assert!(snap.contains("Say MOCK-SKILL-ON.") && !snap.contains("CHANGED"), "{snap}");
    code.stop(&sid, "Stopped by you").await;

    // Jardin's features off for this session: from its next start, no extensions, no key, no
    // GitHub routes or gitconfig — the skill stays.
    let s = code
        .update_with(&sid, None, None, None, Some(false), Some(false), Some(false), None)
        .unwrap();
    assert_eq!(
        (s["exa"].clone(), s["sessions"].clone(), s["github"].clone()),
        (json!(0), json!(0), json!(0))
    );
    assert_eq!((s["declared"]["exa"].clone(), s["declared"]["sessions"].clone(), s["declared"]["github"].clone()), (json!(false), json!(false), json!(false)));
    for f in ["fake-env.json", "fake-args.json"] {
        let _ = std::fs::remove_file(folder.join(f));
    }
    code.start(&sid, 120, 36).await.unwrap();
    let env: Value = until(10, "the fake pi's env again", || {
        std::fs::read_to_string(folder.join("fake-env.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
    })
    .await;
    assert_eq!(env["EXA_API_KEY"], Value::Null);
    assert_eq!(env["PI_EXA_EXT"], Value::Null);
    assert_eq!(env["PI_SESSIONS_EXT"], Value::Null);
    assert_eq!(env["JARDIN_GITCONFIG"], Value::Null);
    assert!(env["JARDIN_SOCK"].is_string(), "the socket stays for the other Jardin features");
    assert_eq!(over_socket(&sock, "GET", "/github/prs", None).await.0, 404, "no GitHub routes with GitHub off");
    let args: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(folder.join("fake-args.json")).unwrap())
            .unwrap();
    assert!(args.windows(2).any(|w| w == ["--skill", "/run/jardin/skills/echo-tutor/SKILL.md"]), "{args:?}");
    code.stop(&sid, "Stopped by you").await;

    // Before a session has started, its skills can still be changed; a skill that doesn't exist
    // is refused.
    let s2 = code
        .create_with("", &[], false, false, true, true, true, &[json!("other-skill")], Some("proj"), Some(&aid), "pi")
        .unwrap();
    let sid2 = s2["id"].as_str().unwrap().to_string();
    assert_eq!(s2["skills"][0]["id"], "other-skill");
    let s2 = code
        .update_with(&sid2, None, None, None, None, None, None, Some(&[]))
        .unwrap();
    assert_eq!(s2["skills"], json!([]));
    let e = code
        .update_with(&sid2, None, None, None, None, None, None, Some(&[json!("nope")]))
        .unwrap_err();
    assert!(e.detail.contains("No such skill"), "{}", e.detail);
}

/// One request over a session's Jardin socket, as its extension makes it: (status, JSON).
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
async fn connected_sessions_message_each_other() {
    let w = world();
    let code = w.code.clone();
    let acct = code
        .import_account(
            &pi_folder(&w.root).to_string_lossy(),
            None,
            "Mine",
            Some("pi"),
        )
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();
    let mk = |title: &str| {
        code.create(title, &[], false, false, Some("proj"), Some(&aid), "pi")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (a, b) = (mk("Frontend"), mk("Backend"));
    let dir = |sid: &str| w.root.join("data/code/sessions").join(sid);
    let (sock_a, sock_b) = (dir(&a).join("jardin.sock"), dir(&b).join("jardin.sock"));

    // Only pi sessions, not one to itself; an unknown session isn't one.
    assert!(code.connect(&a, &a).is_err());
    assert!(code.connect(&a, "ffffffff").is_err());

    // A runs, connected to nothing: it sees no session and can message none.
    code.start(&a, 120, 36).await.unwrap();
    until(10, "A's socket", || sock_a.exists().then_some(())).await;
    let (st, v) = over_socket(&sock_a, "GET", "/v1/peers", None).await;
    assert_eq!((st, v), (200, json!({"peers": []})));
    let (st, v) = over_socket(
        &sock_a,
        "POST",
        "/v1/send",
        Some(json!({"to": b, "text": "hello?"})),
    )
    .await;
    assert_eq!(st, 403, "{v}");
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("only the user can connect")
    );

    // Connected while A runs: A's waiting extension hears of it at once.
    let (_, first) = over_socket(&sock_a, "GET", "/v1/inbox?wait=0", None).await;
    let known = first["version"].as_str().unwrap().to_string();
    let waiting = {
        let sock_a = sock_a.clone();
        tokio::spawn(async move {
            let t = std::time::Instant::now();
            let r = over_socket(
                &sock_a,
                "GET",
                &format!("/v1/inbox?wait=20&known={known}"),
                None,
            )
            .await;
            (t.elapsed(), r)
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let s = code.connect(&a, &b).unwrap();
    assert_eq!(s["links"][0]["id"], json!(b));
    assert_eq!(
        s["declared"]["connected"],
        json!([{"id": b, "title": "Backend"}])
    );
    let (took, (st, v)) = waiting.await.unwrap();
    assert_eq!(st, 200);
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(v["peers"][0]["title"], "Backend");
    assert_eq!(v["peers"][0]["running"], false);
    assert_eq!(v["messages"], json!([]));

    // A message to B, which is stopped: it waits for B, without control characters.
    let (st, v) = over_socket(
        &sock_a,
        "POST",
        "/v1/send",
        Some(json!({"to": b, "text": "Which port does the API\u{1b}[31m use?"})),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["running"], false);
    assert_eq!(code.summary(&b).unwrap()["links"][0]["waiting_in"], 1);
    assert_eq!(code.summary(&a).unwrap()["links"][0]["waiting_out"], 1);

    // B starts: its extension gets the message, may wake it, and says it took it.
    code.start(&b, 120, 36).await.unwrap();
    until(10, "B's socket", || sock_b.exists().then_some(())).await;
    let (_, v) = over_socket(&sock_b, "GET", "/v1/inbox?wait=0", None).await;
    assert_eq!(v["wake"], true);
    assert_eq!(v["peers"][0]["title"], "Frontend");
    assert_eq!(v["peers"][0]["running"], true);
    let m = &v["messages"][0];
    assert_eq!(
        (m["from"].clone(), m["title"].clone()),
        (json!(a), json!("Frontend"))
    );
    assert_eq!(m["text"], "Which port does the API[31m use?");
    let (st, _) = over_socket(
        &sock_b,
        "POST",
        "/v1/inbox/ack",
        Some(json!({"ids": [m["id"]]})),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(code.summary(&b).unwrap()["links"][0]["waiting_in"], 0);
    let known_b = v["version"].as_str().unwrap().to_string();

    // B waits; A's reply-to-come arrives at once. B can't take A's messages for itself twice,
    // nor anyone else's: an ack of a message that isn't its own does nothing.
    let waiting = {
        let sock_b = sock_b.clone();
        let known_b = known_b.clone();
        tokio::spawn(async move {
            let t = std::time::Instant::now();
            let r = over_socket(
                &sock_b,
                "GET",
                &format!("/v1/inbox?wait=20&known={known_b}"),
                None,
            )
            .await;
            (t.elapsed(), r)
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (st, _) = over_socket(
        &sock_a,
        "POST",
        "/v1/send",
        Some(json!({"to": b, "text": "Also: which version?"})),
    )
    .await;
    assert_eq!(st, 200);
    let (took, (_, v)) = waiting.await.unwrap();
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(v["messages"][0]["text"], "Also: which version?");
    let id2 = v["messages"][0]["id"].clone();
    over_socket(
        &sock_a,
        "POST",
        "/v1/inbox/ack",
        Some(json!({"ids": [id2]})),
    )
    .await;
    assert_eq!(
        code.summary(&b).unwrap()["links"][0]["waiting_in"],
        1,
        "A can't take B's messages"
    );
    over_socket(
        &sock_b,
        "POST",
        "/v1/inbox/ack",
        Some(json!({"ids": [id2]})),
    )
    .await;
    // B replies.
    let (st, v) = over_socket(
        &sock_b,
        "POST",
        "/v1/send",
        Some(json!({"to": a, "text": "8080, v2"})),
    )
    .await;
    assert_eq!((st, v["running"].clone()), (200, json!(true)));
    let (_, v) = over_socket(&sock_a, "GET", "/v1/inbox?wait=0", None).await;
    assert_eq!(v["messages"][0]["text"], "8080, v2");

    // You read everything between them.
    let h = code.messages_between(&a, &b, 100).unwrap();
    assert_eq!(h["connected"], true);
    let texts: Vec<&str> = h["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        texts,
        [
            "Which port does the API[31m use?",
            "Also: which version?",
            "8080, v2"
        ]
    );

    // Too long, or empty: refused.
    let (st, _) = over_socket(
        &sock_a,
        "POST",
        "/v1/send",
        Some(json!({"to": b, "text": "x".repeat(33 * 1024)})),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = over_socket(
        &sock_a,
        "POST",
        "/v1/send",
        Some(json!({"to": b, "text": " \u{7} "})),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = over_socket(&sock_a, "POST", "/v1/send", Some(json!({"nope": 1}))).await;
    assert_eq!(st, 422);

    // Two agents can't keep each other running without you: after enough deliveries since your
    // last input, B's messages no longer wake it; your input lets them wake it again.
    until(15, "B idle", || {
        (code.summary(&b).unwrap()["screen"]["state"] == "idle").then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut woke = 0;
    for i in 0..30 {
        let (st, v) = over_socket(
            &sock_a,
            "POST",
            "/v1/send",
            Some(json!({"to": b, "text": format!("ping {i}")})),
        )
        .await;
        if st == 429 {
            break; // at most 30 a minute
        }
        let (_, v2) = over_socket(&sock_b, "GET", "/v1/inbox?wait=0", None).await;
        assert_eq!(v2["messages"][0]["id"], v["id"]);
        if v2["wake"] == true {
            woke += 1;
        }
        over_socket(
            &sock_b,
            "POST",
            "/v1/inbox/ack",
            Some(json!({"ids": [v["id"]]})),
        )
        .await;
    }
    assert_eq!(woke, 25 - 2, "2 woke it before");
    assert_eq!(code.summary(&b).unwrap()["wake_paused"], true);
    let (st, v) = over_socket(
        &sock_a,
        "POST",
        "/v1/send",
        Some(json!({"to": b, "text": "one more"})),
    )
    .await;
    assert_eq!(st, 429, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("a minute"));
    code.send_message(minter().mint(&b, InputClass::Message, b"carry on".to_vec(), "ui-test"))
        .await
        .unwrap();
    assert_eq!(code.summary(&b).unwrap()["wake_paused"], false);

    // Disconnected (while both run): no more messages either way, theirs deleted, and B's
    // extension hears of it.
    let s = code.disconnect(&b, &a).unwrap();
    assert_eq!(s["links"], json!([]));
    let (st, _) = over_socket(
        &sock_b,
        "POST",
        "/v1/send",
        Some(json!({"to": a, "text": "still there?"})),
    )
    .await;
    assert_eq!(st, 403);
    let (_, v) = over_socket(
        &sock_b,
        "GET",
        &format!("/v1/inbox?wait=5&known={known_b}"),
        None,
    )
    .await;
    assert_eq!(v["peers"], json!([]));
    assert_eq!(
        code.messages_between(&a, &b, 100).unwrap(),
        json!({"connected": false, "messages": []})
    );
    assert!(code.disconnect(&a, &b).is_err());

    // Stopped: the sockets are gone. A deleted session takes its connections with it.
    code.connect(&a, &b).unwrap();
    code.stop(&a, "Stopped by you").await;
    code.stop(&b, "Stopped by you").await;
    assert!(!sock_a.exists() && !sock_b.exists());
    code.delete(&b, true).await.unwrap();
    assert_eq!(code.summary(&a).unwrap()["links"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exa_key_is_stored_and_never_shown() {
    let w = world();
    let code = &w.code;
    assert!(!code.exa_configured());
    assert!(code.set_exa_key("  exa-secret-key  ").unwrap());
    assert!(code.exa_configured());
    assert!(code.overview()["exa_configured"].as_bool().unwrap());
    assert!(!code.overview().to_string().contains("exa-secret-key"));
    assert!(
        code.set_exa_key("two words").is_err(),
        "a key isn't whitespace-separated text"
    );
    assert!(code.set_exa_key("line\nbreak").is_err());
    assert!(!code.set_exa_key("").unwrap());
    assert!(!code.exa_configured());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opinions_are_a_global_code_system_instruction_setting() {
    let w = world();
    let code = &w.code;
    let acct = code
        .import_account(&pi_folder(&w.root).to_string_lossy(), None, "", Some("pi"))
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("p", "", &[]).unwrap();

    // The setting starts out as separate opinion defaults, with nothing to warn about yet.
    let info = code.system_instruction().unwrap();
    assert_eq!(info["warning"], false);
    assert_eq!(info["changed"], json!([]));
    let defaults = info["opinion_defaults"].as_array().unwrap();
    assert!(defaults.len() > 1);
    assert!(
        defaults
            .iter()
            .any(|o| o["id"] == "merge-policy" && o["label"] == "Merging or closing pull requests")
    );
    assert!(info["text"].as_str().unwrap().contains("Never merge or close on your own"));

    // A new session gets the setting in its instructions, next to the factual workspace details.
    let s = code
        .create("", &[], false, false, Some("p"), Some(&aid), "pi")
        .unwrap();
    let sid = s["id"].as_str().unwrap();
    let file = w
        .root
        .join("data/code/sessions")
        .join(sid)
        .join("workspace/AGENTS.md");
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains("## Global system instructions"), "{text}");
    assert!(text.contains("Never merge or close on your own"));
    assert!(text.contains("The project folder is not a git repository"));
    assert!(text.contains("Markdown image syntax"));

    // Saving our own text replaces the default opinions in later sessions, but not the facts.
    let saved = code.set_system_instruction("Only the facts.").unwrap();
    assert_eq!(saved["text"], "Only the facts.");
    assert_eq!(saved["warning"], false);
    let s2 = code
        .create("", &[], false, false, Some("p"), Some(&aid), "pi")
        .unwrap();
    let sid2 = s2["id"].as_str().unwrap();
    let text2 = std::fs::read_to_string(
        w.root
            .join("data/code/sessions")
            .join(sid2)
            .join("workspace/AGENTS.md"),
    )
    .unwrap();
    assert!(text2.contains("Only the facts."));
    assert!(!text2.contains("Never merge or close on your own"));
    assert!(!text2.contains("Big files (data, downloads)"));
    assert!(text2.contains("The project folder is not a git repository"));

    let too_long = "x".repeat(jardin_code::opinions::SYSTEM_INSTRUCTION_MAX_CHARS + 1);
    assert!(code.set_system_instruction(&too_long).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_files_tree_and_preview() {
    let w = world();
    let code = &w.code;
    code.create_project("p", "", &[]).unwrap();
    let root = w.root.join("data/projects/p");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("README.md"), b"# Hello\n").unwrap();
    std::fs::write(root.join("src/main.rs"), b"fn main() {}\n").unwrap();
    std::fs::write(root.join("pixel.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    std::fs::write(root.join("big.txt"), vec![b'a'; (5 << 20) + 1]).unwrap();
    let outside = w.root.join("secret.txt");
    std::fs::write(&outside, b"no").unwrap();
    symlink(&outside, root.join("link.txt")).unwrap();

    let p = code.project("p").unwrap();
    let root_files = p["files"].as_array().unwrap();
    assert!(
        root_files
            .iter()
            .any(|f| f["name"] == "src" && f["dir"] == true && f["path"] == "src")
    );
    assert!(
        root_files
            .iter()
            .any(|f| f["name"] == "README.md" && f["path"] == "README.md" && f["size"] == 8)
    );
    let sub = code.project_files("p", "src", 50).unwrap();
    let entries = sub["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["name"], "main.rs");
    assert_eq!(entries[0]["path"], "src/main.rs");
    assert_eq!(sub["truncated"], false);
    assert!(code.project_files("p", "../p", 50).is_err());
    // A symlink isn't followed, and the answer says why rather than pretending it vanished.
    let e = code.project_files("p", "link.txt", 50).unwrap_err();
    assert!(
        e.detail.contains("symlink") || e.detail.contains("not a folder"),
        "{}",
        e.detail
    );

    let (text, mime) = code.project_file("p", "README.md").unwrap();
    assert_eq!(text, b"# Hello\n");
    assert!(mime.starts_with("text/plain"));
    let (png, mime) = code.project_file("p", "pixel.png").unwrap();
    assert_eq!(png, b"\x89PNG\r\n\x1a\n");
    assert_eq!(mime, "image/png");
    let big = code.project_file("p", "big.txt").unwrap_err();
    assert!(
        big.detail.contains("too large") || big.detail.contains("aren't previewed"),
        "{}",
        big.detail
    );
    let (mut f, size) = code.project_download("p", "big.txt").unwrap();
    assert_eq!(size, (5 << 20) + 1);
    let mut buf = [0u8; 1];
    assert_eq!(std::io::Read::read(&mut f, &mut buf).unwrap(), 1);
    assert!(code.project_download("p", "link.txt").is_err());
    assert!(code.project_download("p", "../../secret.txt").is_err());
    assert!(
        code.project_file("p", "link.txt").is_err(),
        "symlinks aren't followed"
    );
    assert!(code.project_file("p", "../../secret.txt").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pi_setup_saves_the_selected_model_as_default() {
    let w = world();
    let code = &w.code;
    let acct = code
        .import_account(&pi_folder(&w.root).to_string_lossy(), None, "p", Some("pi"))
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    assert_eq!(acct["model"], "anthropic/claude");

    // What the setup terminal saves: defaultProvider/defaultModel in the account's settings.json,
    // keeping the rest of the settings.
    let settings = w.root.join("data/code/accounts").join(&aid).join("state/pi/settings.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    v["other"] = json!(true);
    std::fs::write(&settings, serde_json::to_vec(&v).unwrap()).unwrap();
    assert!(code.accounts.set_pi_default_model(&aid, "mock/pro-1").unwrap());
    let acct = code.accounts_list().into_iter().find(|a| a["id"] == aid).unwrap();
    assert_eq!(acct["model"], "mock/pro-1");
    let v: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    assert_eq!(v["defaultProvider"], "mock");
    assert_eq!(v["defaultModel"], "pro-1");
    assert_eq!(v["other"], true);
    assert!(!code.accounts.set_pi_default_model(&aid, "mock/pro-1").unwrap());
    assert!(code.accounts.set_pi_default_model(&aid, "no-slash").is_err());
    assert!(code.accounts.set_pi_default_model(&aid, "mock/bad id").is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn projects_can_live_on_more_than_one_root() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let extra = tmp.path().join("disk2/projects");
    let missing = tmp.path().join("disk3/projects");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::create_dir_all(data.join("projects")).unwrap();
    let db = jardin_store::Db::open(&data.join("state.db")).unwrap();
    jardin_code::db::migrate(&db).unwrap();
    let p = jardin_code::projects::Projects::new(
        vec![data.join("projects"), extra.clone(), missing.clone()],
        db,
    );
    let info = p.roots_info();
    assert_eq!(info[0]["default"], true);
    assert_eq!(info[0]["available"], true);
    assert_eq!(info[1]["available"], true);
    assert_eq!(info[2]["available"], false);

    // Default root when none is given, and a chosen second root.
    p.create("default-one", "", &[], None).unwrap();
    assert!(data.join("projects/default-one").is_dir());
    p.create("second", "", &[], Some(&extra.to_string_lossy())).unwrap();
    assert!(extra.join("second").is_dir());
    assert_eq!(p.path("second"), extra.join("second"));
    let got = p.get("second", &|_| false).unwrap();
    assert_eq!(got["root"], json!(extra.to_string_lossy()));
    assert_eq!(got["path"], json!(extra.join("second").to_string_lossy()));
    assert_eq!(got["available"], true);
    // A root that isn't configured or isn't available is refused, never created on the root disk.
    assert!(p.create("bad", "", &[], Some("/tmp/not-a-root")).is_err());
    let e = p.create("nope", "", &[], Some(&missing.to_string_lossy())).unwrap_err();
    assert!(e.detail.contains("isn't available"), "{}", e.detail);
    assert!(!missing.exists(), "a missing disk root is not created on the root disk");
    // File listing and delete work on the non-default root; deleting files removes only that folder.
    std::fs::write(extra.join("second/a.txt"), b"hi").unwrap();
    assert!(p.list_dir("second", "", 50).unwrap()["entries"].as_array().unwrap().len() == 1);
    p.delete("second", true, &|_| false).unwrap();
    assert!(!extra.join("second").exists());
    assert!(extra.is_dir());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persisted_background_and_timers_visible_while_stopped() {
    let w = world();
    let code = &w.code;
    let acct = code
        .import_account(
            &pi_folder(&w.root).to_string_lossy(),
            None,
            "Mine",
            Some("pi"),
        )
        .unwrap();
    let aid = acct["id"].as_str().unwrap().to_string();
    code.create_project("proj", "", &[]).unwrap();
    let sid = code
        .create("bg-persist", &[], false, false, Some("proj"), Some(&aid), "pi")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let live_dir = w
        .root
        .join("data/code/sessions")
        .join(&sid)
        .join("state/pi-live");
    std::fs::create_dir_all(&live_dir).unwrap();
    std::fs::write(
        live_dir.join("background.json"),
        json!({
            "v": 1,
            "nextJobId": 2,
            "nextTimerId": 2,
            "jobs": [{
                "id": "bg-1",
                "tool": "bash",
                "label": "train",
                "argsSummary": "python train.py",
                "status": "interrupted",
                "promoted": true,
                "startedAt": 1000,
                "finishedAt": 5000,
                "error": "Interrupted by session/server restart",
                "outputFile": "/run/pi-live/bg-output/jardin-bg-bg-1.txt",
                "output": "epoch 2/10"
            }],
            "timers": [{
                "id": "timer-1",
                "label": "check",
                "message": "Check the training run",
                "delaySec": 300,
                "createdAt": 1000,
                "fireAt": 301000,
                "firedAt": null,
                "status": "active"
            }],
            "pendingMessages": []
        })
        .to_string(),
    )
    .unwrap();
    let s = code.summary(&sid).unwrap();
    assert_eq!(s["running"], false);
    assert_eq!(s["background_jobs"][0]["id"], "bg-1");
    assert_eq!(s["background_jobs"][0]["status"], "interrupted");
    assert_eq!(s["background_jobs"][0]["args"], "python train.py");
    assert_eq!(
        s["background_jobs"][0]["outputFile"],
        "/run/pi-live/bg-output/jardin-bg-bg-1.txt"
    );
    assert_eq!(s["timers"][0]["id"], "timer-1");
    assert_eq!(s["timers"][0]["status"], "active");
    assert_eq!(s["timers"][0]["message"], "Check the training run");
}
