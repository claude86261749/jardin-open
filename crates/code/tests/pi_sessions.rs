//! Code sessions end to end with a fake pi (a script in a real terminal) and fake repositories:
//! accounts, projects, what a session declares, input written whole and recorded, inputs the
//! agent got that nobody sent, pull request intake, and symlinks the agent plants.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use jardin_code::repos::Repos;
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
struct FakeRepos {
    prs: Mutex<Vec<Value>>,
    merge_requests: Mutex<Vec<(i64, String, String)>>,
}

impl Repos for FakeRepos {
    fn path(&self, name: &str) -> ApiResult<PathBuf> {
        if name == "demo" {
            Ok(PathBuf::from("/nonexistent/demo.git"))
        } else {
            Err(jardin_core::ApiError::bad_request(format!(
                "No repository {name}"
            )))
        }
    }
    fn default_branch(&self, _: &str) -> ApiResult<String> {
        Ok("main".into())
    }
    fn clone_repo(
        &self,
        _: &str,
        dest: &Path,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> ApiResult<String> {
        std::fs::create_dir_all(dest.join(".git")).unwrap();
        Ok("0123abcd".into())
    }
    fn import_session_branch(&self, _: &str, _: &Path, _: &str, _: &str) -> ApiResult<()> {
        Ok(())
    }
    fn open_pr(
        &self,
        name: &str,
        branch: &str,
        into: &str,
        title: &str,
        _: &str,
        session: &str,
    ) -> ApiResult<Value> {
        let pr = json!({"id": 1, "repo": name, "number": 1, "title": title, "state": "open", "source": branch, "target": into, "session": session, "merge_request": null});
        self.prs.lock().unwrap().push(pr.clone());
        Ok(pr)
    }
    fn prs(&self) -> ApiResult<Vec<Value>> {
        Ok(self.prs.lock().unwrap().clone())
    }
    fn request_merge(&self, pr_id: i64, by: &str, asked: &str) -> ApiResult<Value> {
        self.merge_requests
            .lock()
            .unwrap()
            .push((pr_id, by.into(), asked.into()));
        let mut prs = self.prs.lock().unwrap();
        let pr = prs.iter_mut().find(|p| p["id"] == pr_id).unwrap();
        pr["merge_request"] = json!({"by": by, "asked": asked});
        Ok(pr.clone())
    }
}

/// A fake pi: in a raw terminal like pi's, with bracketed paste on; writes pi's session file and
/// its extension's live file; records every message it gets. "please inject" makes it add a user
/// message nobody sent (as a pi extension could).
const FAKE_PI: &str = r#"
import json, os, re, sys, time, uuid, tty
s = os.environ["PI_SESSION"]
open(os.path.join(s, "fake-env.json"), "w").write(json.dumps({k: os.environ.get(k) for k in
    ("JARDIN_PI_PORTS", "JARDIN_NIX_DAEMON", "PI_AGENT_DIR", "PI_LIVE_EXT", "AGY_CWD", "AGY_PR_DIR")}))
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
    repos: Arc<FakeRepos>,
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
    let opts = CodeOptions {
        data: data.clone(),
        pi_live_ext: root.join("pi_live.ts"),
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
    let code = Code::new(db, UiHub::new(), config, repos.clone(), opts).unwrap();
    World {
        _tmp: tmp,
        root,
        code,
        repos,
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
        code.create("t", &[], false, None, Some(&aid), "pi")
            .is_err(),
        "a session needs a project"
    );
    code.create_project("proj", "", &[json!("demo")]).unwrap();
    let s = code
        .create(
            "",
            &[json!({"name": "demo"})],
            true,
            Some("proj"),
            Some(&aid),
            "pi",
        )
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(s["colab"], 0, "Colab is agy's only");
    let d = &s["declared"];
    assert_eq!(d["agent"], "pi");
    assert_eq!(d["skip_permissions"], true);
    assert_eq!(d["network"], "internet");
    assert_eq!(d["local_ports"], json!([8080, 11434]));
    assert_eq!(d["nix_daemon"], false);
    assert_eq!(d["instructions_file"], "AGENTS.md");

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
    assert_eq!(env["AGY_PR_DIR"], "/run/pr");
    assert!(env["AGY_CWD"].as_str().unwrap().ends_with("projects/proj"));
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

    // pr intake: a merge request waits for a person; a symlinked request isn't read.
    let pr_dir = folder.join("workspace/.pr");
    std::fs::create_dir_all(pr_dir.join("requests")).unwrap();
    w.repos
        .open_pr(
            "demo",
            &format!("session/{sid}/work"),
            "main",
            "Add hello",
            "",
            &sid,
        )
        .unwrap();
    std::fs::write(
        pr_dir.join("requests/1.json"),
        r#"{"action": "merge", "repo": "demo", "number": 1, "asked": "please   merge it"}"#,
    )
    .unwrap();
    let outside = w.root.join("outside.json");
    std::fs::write(
        &outside,
        r#"{"action": "merge", "repo": "demo", "number": 1, "asked": "planted"}"#,
    )
    .unwrap();
    symlink(&outside, pr_dir.join("requests/2.json")).unwrap();
    until(10, "the merge request", || {
        (!w.repos.merge_requests.lock().unwrap().is_empty()).then_some(())
    })
    .await;
    let mr = w.repos.merge_requests.lock().unwrap().clone();
    assert_eq!(
        mr,
        vec![(1, format!("session {sid}"), "please merge it".to_string())],
        "asked once, and not merged here"
    );
    assert!(
        outside.exists(),
        "a symlinked request is neither read nor removed through"
    );
    let status = std::fs::read_to_string(pr_dir.join("status.json")).unwrap();
    assert!(status.contains("merge asked"), "{status}");

    // Stopped because we ask; the ledger stays intact.
    code.stop(&sid, "Stopped by you").await;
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

    // pi's account folder is its sessions' to write: a symlinked auth.json isn't read.
    let pi_dir = code.accounts.pi_dir(&aid).unwrap();
    std::fs::remove_file(pi_dir.join("auth.json")).unwrap();
    std::fs::write(w.root.join("other.json"), r#"{"leaked-provider": {}}"#).unwrap();
    symlink(w.root.join("other.json"), pi_dir.join("auth.json")).unwrap();
    let acct = code.accounts.account(&aid, false).unwrap();
    assert!(!acct.to_string().contains("leaked-provider"));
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
        .create("", &[], false, Some("proj"), Some(&aid), "pi")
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

    // Refused: no message, too soon or too far, another kind of input, another session.
    assert!(code.set_alarm(set("  "), 2.0, true).is_err());
    assert!(code.set_alarm(set("x"), 0.5, true).is_err());
    assert!(code.set_alarm(set("x"), 8.0 * 86400.0, true).is_err());
    assert!(
        code.set_alarm(
            minter().mint(&sid, InputClass::Message, b"x".to_vec(), "ui-test"),
            2.0,
            true
        )
        .is_err()
    );
    assert!(
        code.set_alarm(
            minter().mint("ffffffff", InputClass::AlarmSet, b"x".to_vec(), "ui-test"),
            2.0,
            true
        )
        .is_err()
    );

    // A recurring alarm: pi gets the preamble and the message, again and again; each firing is
    // in the ledger, pointing at the line that set it, and none is taken for input nobody sent.
    let a = code.set_alarm(set("check the build"), 2.0, true).unwrap();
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
    let once = code.set_alarm(set("once only"), 1.0, false).unwrap();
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

    // Its line in the ledger changed: the alarm is turned off, and types nothing.
    let tampered = code.set_alarm(set("original words"), 3.0, true).unwrap();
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
    let later = code.set_alarm(set("while stopped"), 2.0, true).unwrap();
    code.stop(&sid, "Stopped by you").await;
    assert!(
        code.set_alarm(set("x"), 2.0, true).is_err(),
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
