//! The sandbox, for real. These need bubblewrap on PATH (they say SKIPPED otherwise); run
//! them inside the Nix shell, which also brings pasta and the sandbox environment.

use std::time::Instant;

use serde_json::{Value, json};

use super::Shell;
use crate::testutil::{args, ctx, have, settings};
use crate::toolset::{ToolCtx, Toolset};

const SPEC: &str = include_str!("toolset.json");

fn shell() -> (tempfile::TempDir, Shell) {
    let dir = tempfile::tempdir().unwrap();
    let shell = Shell::with_root(dir.path().join("sandbox"));
    (dir, shell)
}

fn with(changes: Value) -> ToolCtx {
    ctx("chat-1", settings(SPEC, changes)).0
}

async fn run(sh: &Shell, c: &ToolCtx, command: &str) -> Value {
    sh.call("shell_run", args(json!({"command": command})), c)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_runs_and_its_output_comes_back() {
    if !have("bwrap") {
        return;
    }
    let (_dir, sh) = shell();
    let c = with(json!({}));
    let st = sh.status(&c.settings).unwrap();
    assert!(st.ok, "{}", st.detail);
    let r = run(
        &sh,
        &c,
        "echo hi > f.txt; cat f.txt; id -u; ls /home /root 2>&1 | head -2; echo oops >&2; exit 3",
    )
    .await;
    assert_eq!(r["exit_code"], 3, "{r}");
    let out = r["stdout"].as_str().unwrap();
    assert!(
        out.starts_with("hi\n1000\n") && out.contains("No such file"),
        "{r}"
    );
    assert_eq!(r["stderr"], "oops\n");
    assert!(r.get("killed").is_none() && r.get("note").is_none(), "{r}");
    for k in ["seconds", "cpu_seconds", "peak_memory_mb"] {
        assert!(r[k].is_f64(), "{k}: {r}");
    }
    // Files stay between commands and the file functions see them.
    let read = sh
        .call("shell_read_file", args(json!({"path": "/work/f.txt"})), &c)
        .await
        .unwrap();
    assert_eq!(
        read,
        json!({"path": "/work/f.txt", "content": "hi\n", "characters": 3})
    );
    let w = sh
        .call(
            "shell_write_file",
            args(json!({"path": "sub/g.txt", "content": "x\ny"})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(w, json!({"written": "/work/sub/g.txt", "bytes": 3}));
    assert_eq!(run(&sh, &c, "cat sub/g.txt").await["stdout"], "x\ny");
    let r = sh
        .call(
            "shell_run",
            args(json!({"command": "cat", "stdin": "fed in"})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["stdout"], "fed in");
    // A chat's workspace is its own.
    let other = ctx("chat-2", settings(SPEC, json!({}))).0;
    assert_eq!(run(&sh, &other, "ls").await["stdout"], "");
    sh.call("shell_reset", args(json!({})), &c).await.unwrap();
    assert_eq!(run(&sh, &c, "ls").await["stdout"], "");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wall_clock_and_output_limits_work() {
    if !have("bwrap") {
        return;
    }
    let (_dir, sh) = shell();
    let c = with(json!({"timeout": 2, "output_kb": 1}));
    let t0 = Instant::now();
    let r = run(&sh, &c, "echo started; sleep 30").await;
    assert_eq!(r["killed"], "stopped: time limit (2 s)", "{r}");
    assert_eq!(r["stdout"], "started\n");
    assert!(t0.elapsed().as_secs() < 10, "{:?}", t0.elapsed());
    // A shorter limit of the call's own applies, a longer one doesn't.
    let r = sh
        .call(
            "shell_run",
            args(json!({"command": "sleep 30", "timeout": 1})),
            &c,
        )
        .await
        .unwrap();
    assert_eq!(r["killed"], "stopped: time limit (1 s)", "{r}");
    let r = run(
        &sh,
        &c,
        "head -c 5000 /dev/zero | tr '\\0' a; echo; echo end",
    )
    .await;
    let out = r["stdout"].as_str().unwrap();
    assert!(
        out.contains("…[3981 bytes cut]…") && out.starts_with("aaaa") && out.len() < 2200,
        "{r}"
    );
    assert_eq!(
        r["note"],
        "output over 1 KB was cut in the middle; write it to a file and read parts"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cpu_and_process_limits_stop_the_command() {
    if !have("bwrap") {
        return;
    }
    let (_dir, sh) = shell();
    let c = with(json!({"cpu_seconds": 1, "max_processes": 8}));
    let r = run(&sh, &c, "while :; do :; done").await;
    assert!(
        r["killed"]
            .as_str()
            .unwrap_or("")
            .contains("CPU time limit (1 s)"),
        "{r}"
    );
    let r = run(&sh, &c, "for i in $(seq 40); do sleep 5 & done; wait").await;
    let stopped =
        r["killed"].as_str().unwrap_or("").contains("process limit") || r["exit_code"] != 0;
    assert!(stopped, "{r}");
    // Memory, as the end-to-end tests try it.
    let c = with(json!({"memory_mb": 200}));
    let probe = "command -v python3 >/dev/null || { echo no-python; exit; }
python3 -c 'x = [bytearray(2**20) for _ in range(1000)]'";
    let r = run(&sh, &c, probe).await;
    if r["stdout"] == "no-python\n" {
        eprintln!("SKIPPED (memory): no python3 in the sandbox");
        return;
    }
    let memory = r["killed"].as_str().unwrap_or("").contains("memory")
        || r["stderr"].as_str().unwrap_or("").contains("MemoryError");
    assert!(memory, "{r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn network_off_means_no_network() {
    if !have("bwrap") {
        return;
    }
    // A service on this computer: reachable from here, and with "full" from the sandbox.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            use std::io::Write;
            let mut s = s;
            let _ = s.write_all(b"hello from the host\n");
        }
    });
    let (_dir, sh) = shell();
    let probe = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && head -1 <&3");
    let off = run(&sh, &with(json!({})), &probe).await;
    assert_ne!(off["exit_code"], 0, "{off}");
    assert!(!off["stdout"].as_str().unwrap().contains("hello"), "{off}");
    let ifaces = run(
        &sh,
        &with(json!({})),
        "cat /proc/net/dev | tail -n +3 | cut -d: -f1 | tr -d ' '",
    )
    .await;
    assert_eq!(ifaces["stdout"], "lo\n", "{ifaces}");
    let full = run(&sh, &with(json!({"network": "full"})), &probe).await;
    assert_eq!(full["stdout"], "hello from the host\n", "{full}");
    if which::which("pasta").is_ok() {
        // "internet" reaches out, but not this computer's own services.
        let net = run(&sh, &with(json!({"network": "internet"})), &probe).await;
        assert!(!net["stdout"].as_str().unwrap().contains("hello"), "{net}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn symlinks_in_the_workspace_lead_nowhere_outside() {
    if !have("bwrap") {
        return;
    }
    let (dir, sh) = shell();
    let c = with(json!({}));
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "the host's secret").unwrap();
    let make = format!(
        "ln -s {} abs; ln -s ../.. up; ln -s /etc/passwd pw; echo ok",
        secret.display()
    );
    assert_eq!(run(&sh, &c, &make).await["stdout"], "ok\n");
    for path in ["abs", "up/secret.txt", "/work/up/secret.txt", "pw"] {
        for f in ["shell_read_file", "shell_show_file"] {
            let e = sh
                .call(f, args(json!({"path": path})), &c)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                e.contains("is outside the workspace (/work)"),
                "{f} {path}: {e}"
            );
        }
    }
    for path in ["abs", "up/secret.txt", "up/new.txt"] {
        let e = sh
            .call(
                "shell_write_file",
                args(json!({"path": path, "content": "x"})),
                &c,
            )
            .await
            .unwrap_err();
        assert!(
            e.to_string().contains("is outside the workspace (/work)"),
            "{path}: {e}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(&secret).unwrap(),
        "the host's secret"
    );
    assert!(!dir.path().join("new.txt").exists());
    // From inside, the sandbox sees none of it either.
    let r = run(
        &sh,
        &c,
        "cat abs up/secret.txt 2>&1; ls /work/up/ 2>&1 | head -3",
    )
    .await;
    assert!(
        !r["stdout"].as_str().unwrap().contains("the host's secret"),
        "{r}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nested_user_namespaces_are_off_where_bwrap_can() {
    if !have("bwrap") {
        return;
    }
    let (_dir, sh) = shell();
    let c = with(json!({}));
    let st = sh.status(&c.settings).unwrap();
    if !st.detail.contains("nested user namespaces: off") {
        eprintln!(
            "SKIPPED: this bwrap has no --disable-userns ({})",
            st.detail
        );
        return;
    }
    // A user namespace can't be made inside, so neither can a sandbox in the sandbox.
    let probe = "command -v python3 >/dev/null || { echo no-python; exit; }
python3 -c 'import os; os.unshare(os.CLONE_NEWUSER); print(\"made one\")' 2>&1";
    let r = run(&sh, &c, probe).await;
    let out = r["stdout"].as_str().unwrap();
    if out.starts_with("no-python") {
        eprintln!("SKIPPED: no python3 in the sandbox to try it with");
        return;
    }
    assert!(
        !out.lines().any(|l| l == "made one") && out.contains("Errno"),
        "{r}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_bwrap_is_said_plainly() {
    let (_dir, sh) = shell();
    let c = with(json!({"network": "internet"}));
    let st = sh.status(&c.settings).unwrap();
    if which::which("bwrap").is_err() {
        assert!(!st.ok && st.detail.contains("bwrap"), "{}", st.detail);
        let e = sh
            .call("shell_run", args(json!({"command": "true"})), &c)
            .await
            .unwrap_err();
        assert!(e.to_string().starts_with("RuntimeError: bubblewrap"), "{e}");
    } else {
        assert_eq!(st.ok, which::which("pasta").is_ok(), "{}", st.detail);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_sandbox_environment_is_visible() {
    if !have("bwrap") {
        return;
    }
    if crate::env::path("SANDBOX_ENV").is_none() {
        eprintln!("SKIPPED: no Nix sandbox environment (JARDIN_SANDBOX_ENV)");
        return;
    }
    let (_dir, sh) = shell();
    let c = with(json!({}));
    let probe = r#"ls /nix/store | grep -ciE 'firefox|playwright|fastapi|bubblewrap'
python3 -c 'import numpy, PIL, requests; print("numpy", numpy.arange(4).sum())'
cat > z.c <<'X'
#include <stdio.h>
#include <zlib.h>
int main(void) { printf("zlib %s\n", zlibVersion()); return 0; }
X
gcc z.c -o z -lz && ./z | cut -c1-5
ls / | tr '\n' ' '"#;
    let r = run(&sh, &c, probe).await;
    let out = r["stdout"].as_str().unwrap();
    assert!(out.starts_with("0\nnumpy 6\nzlib \n"), "{r}");
    assert!(!out.contains("home") && !out.contains("root"), "{r}");
}
