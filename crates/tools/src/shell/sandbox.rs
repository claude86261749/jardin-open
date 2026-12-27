//! Running one command in the sandbox: the bubblewrap command line, the limits, the watchdog.
//!
//! Each command runs under bubblewrap in new user, PID, IPC, UTS, cgroup and (unless the
//! network is on) network namespaces, with every capability dropped and, where bwrap can,
//! nested user namespaces turned off (`--disable-userns`). It sees `/work` (the chat's
//! workspace), a private `/tmp` of limited size and, read-only, only the store paths its own
//! programs need (the closure of the Nix sandbox environment). Nothing else of this computer.
//!
//! Limits, enforced three ways where possible:
//! - rlimits set by the sandbox's shell before the command runs (CPU seconds, data segment,
//!   file size, open files, processes, no core dumps). A process can lower them but not raise
//!   them back: it has no capabilities.
//! - a watchdog that sums private resident memory, CPU time and processes over the whole
//!   process tree every 0.1 s and kills it when one goes over, and a wall-clock limit;
//! - CPU affinity (pinned to as many CPUs as it has cores) and, when `systemd-run --user`
//!   works, a transient scope with MemoryMax, MemorySwapMax=0, CPUQuota and TasksMax.
//!
//! Network: "off" is an empty network namespace; "internet" uses pasta (`--no-map-gw`), which
//! reaches the internet but not this computer's own services; "full" shares this computer's
//! network, local services included (an intended choice: the server's own API asks for a
//! sign-in secret the sandbox doesn't have).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use super::procs;
use crate::pyfmt;
use crate::toolset::{Settings, Status, ToolError};

/// The network a sandbox gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Off,
    Internet,
    Full,
}

/// The limits of one command, from the toolset's settings.
#[derive(Debug, Clone)]
pub struct Limits {
    pub cpu_seconds: f64,
    pub cpu_cores: f64,
    pub memory_mb: f64,
    pub timeout: f64,
    pub max_processes: f64,
    pub max_file_mb: f64,
    pub tmp_mb: f64,
    pub output_kb: f64,
    pub network: Network,
}

impl Limits {
    pub fn from(s: &Settings) -> Self {
        let network = match s.text("network").as_str() {
            "internet" => Network::Internet,
            "full" => Network::Full,
            _ => Network::Off,
        };
        Self {
            cpu_seconds: s.num("cpu_seconds"),
            cpu_cores: s.num("cpu_cores"),
            memory_mb: s.num("memory_mb"),
            timeout: s.num("timeout"),
            max_processes: s.num("max_processes"),
            max_file_mb: s.num("max_file_mb"),
            tmp_mb: s.num("tmp_mb"),
            output_kb: s.num("output_kb"),
            network,
        }
    }
}

/// What this computer offers the sandbox: bubblewrap, pasta, systemd, the Nix environment.
/// Probed once and kept (no globals: the shell toolset owns it).
pub struct SandboxEnv {
    /// A Nix buildEnv with `bin/` and `etc/ssl` (`$JARDIN_SANDBOX_ENV`).
    env: Option<PathBuf>,
    /// The store paths `env` needs, one per line (Nix's closureInfo; `$JARDIN_SANDBOX_CLOSURE`).
    closure_file: Option<PathBuf>,
    closure: OnceLock<Option<Vec<String>>>,
    systemd: OnceLock<bool>,
    userns: std::sync::Mutex<Vec<(PathBuf, bool)>>,
    next_cpu: AtomicUsize,
}

impl SandboxEnv {
    pub fn from_env() -> Self {
        Self {
            env: crate::env::path("SANDBOX_ENV"),
            closure_file: crate::env::path("SANDBOX_CLOSURE"),
            closure: OnceLock::new(),
            systemd: OnceLock::new(),
            userns: std::sync::Mutex::new(Vec::new()),
            next_cpu: AtomicUsize::new(0),
        }
    }

    pub fn bwrap(&self) -> Option<PathBuf> {
        crate::env::program("bwrap")
    }

    pub fn pasta(&self) -> Option<PathBuf> {
        crate::env::program("pasta")
    }

    /// PATH inside the sandbox, and the host folders to bind for it.
    fn program_path(&self) -> (String, Vec<&'static str>) {
        if let Some(env) = self.env.as_ref().filter(|e| e.join("bin").is_dir()) {
            return (format!("{}/bin", env.display()), vec![]);
        }
        // Without the Nix sandbox environment: the host's own programs, read-only.
        let binds = ["/usr", "/bin", "/lib", "/lib64", "/lib32", "/sbin"]
            .into_iter()
            .filter(|d| Path::new(d).exists());
        ("/usr/local/bin:/usr/bin:/bin".into(), binds.collect())
    }

    /// The store paths to mount, or `None` to mount the whole `/nix/store`.
    fn store_paths(&self) -> Option<&[String]> {
        self.closure
            .get_or_init(|| {
                let text = std::fs::read_to_string(self.closure_file.as_ref()?).ok()?;
                let paths: Vec<String> = text
                    .lines()
                    .map(str::trim)
                    .filter(|p| {
                        p.strip_prefix("/nix/store/")
                            .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
                    })
                    .map(str::to_string)
                    .collect();
                (!paths.is_empty()).then_some(paths)
            })
            .as_deref()
    }

    fn systemd_scope_works(&self) -> bool {
        *self.systemd.get_or_init(|| {
            let Ok(tool) = which::which("systemd-run") else {
                return false;
            };
            let mut cmd = std::process::Command::new(tool);
            cmd.args([
                "--user",
                "--scope",
                "--quiet",
                "-p",
                "MemoryMax=64M",
                "true",
            ]);
            cmd.env_clear()
                .envs(host_env())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            run_with_deadline(cmd, Duration::from_secs(10))
        })
    }

    /// Whether this bwrap has `--disable-userns` (asked once per bwrap binary).
    fn disables_userns(&self, bwrap: &Path) -> bool {
        let mut known = self.userns.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, v)) = known.iter().find(|(p, _)| p == bwrap) {
            return *v;
        }
        let v = std::process::Command::new(bwrap)
            .arg("--help")
            .env_clear()
            .envs(host_env())
            .stdin(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("--disable-userns"))
            .unwrap_or(false);
        known.push((bwrap.to_path_buf(), v));
        v
    }

    /// Whether the sandbox can run here, and how.
    pub fn status(&self, s: &Settings, root: Result<(), String>, workspaces: &Path) -> Status {
        if !cfg!(target_os = "linux") {
            return Status::not_ok("The sandbox needs Linux (bubblewrap).");
        }
        let Some(bwrap) = self.bwrap() else {
            return Status::not_ok(
                "bubblewrap (bwrap) isn't installed; run the server with the Nix package.",
            );
        };
        if let Err(e) = root {
            return Status::not_ok(format!("The sandbox can't keep workspaces: {e}"));
        }
        let (_, binds) = self.program_path();
        let mut parts = vec![format!("bubblewrap: {}", bwrap.display())];
        parts.push(if binds.is_empty() {
            "programs: the Nix sandbox environment".into()
        } else {
            "programs: this computer's /usr (no Nix sandbox environment)".into()
        });
        parts.push(match self.store_paths() {
            Some(p) => format!("store: only the sandbox's own {} paths", p.len()),
            None => "store: the whole /nix/store (no closure list)".into(),
        });
        parts.push(if self.systemd_scope_works() {
            "CPU cores and memory: systemd scope + rlimits + watchdog".into()
        } else {
            "memory and CPU time: rlimits + watchdog; cores: CPU affinity (no systemd user scope)"
                .into()
        });
        parts.push(if self.disables_userns(&bwrap) {
            "nested user namespaces: off".into()
        } else {
            "nested user namespaces: allowed (this bwrap has no --disable-userns)".into()
        });
        parts.push(format!("workspaces: {}", workspaces.display()));
        if s.text("network") == "internet" && self.pasta().is_none() {
            return Status::not_ok(
                "Network 'internet' needs pasta (passt), which isn't installed.",
            );
        }
        Status::ok(parts.join("; "))
    }

    /// The full command line: [systemd-run ...] [pasta ...] bwrap ... -- bash -c '<limits>; <command>'.
    pub fn command(
        &self,
        bwrap: &Path,
        ws: &Path,
        command: &str,
        l: &Limits,
        etc: &Path,
    ) -> Vec<OsString> {
        let (path, binds) = self.program_path();
        let s = |x: &str| OsString::from(x);
        let p = |x: &Path| x.as_os_str().to_os_string();
        let mut a: Vec<OsString> = vec![p(bwrap)];
        for x in ["--die-with-parent", "--new-session", "--unshare-user"] {
            a.push(s(x));
        }
        if self.disables_userns(bwrap) {
            a.push(s("--disable-userns"));
        }
        for x in [
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-cgroup-try",
            "--uid",
            "1000",
            "--gid",
            "1000",
        ] {
            a.push(s(x));
        }
        for x in [
            "--hostname",
            "sandbox",
            "--cap-drop",
            "ALL",
            "--clearenv",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
        ] {
            a.push(s(x));
        }
        a.extend([
            s("--size"),
            s(&((l.tmp_mb as i64) * 1024 * 1024).to_string()),
            s("--tmpfs"),
            s("/tmp"),
        ]);
        a.extend([s("--bind"), p(ws), s("/work"), s("--chdir"), s("/work")]);
        for name in ["passwd", "group", "hosts"] {
            a.extend([
                s("--ro-bind"),
                p(&etc.join(name)),
                s(&format!("/etc/{name}")),
            ]);
        }
        let node_mb = ((l.memory_mb * 3.0 / 4.0).floor() as i64).max(64);
        for (k, v) in [
            ("HOME", "/work".to_string()),
            ("PATH", path),
            ("TMPDIR", "/tmp".into()),
            ("LANG", "C.UTF-8".into()),
            ("USER", "sandbox".into()),
            ("TERM", "dumb".into()),
            ("PYTHONDONTWRITEBYTECODE", "1".into()),
            ("MPLBACKEND", "Agg".into()),
            ("NODE_OPTIONS", format!("--max-old-space-size={node_mb}")),
        ] {
            a.extend([s("--setenv"), s(k), s(&v)]);
        }
        for b in binds {
            a.extend([s("--ro-bind"), s(b), s(b)]);
        }
        match self.store_paths() {
            Some(paths) => {
                for sp in paths {
                    a.extend([s("--ro-bind"), s(sp), s(sp)]);
                }
            }
            None => a.extend([s("--ro-bind-try"), s("/nix/store"), s("/nix/store")]),
        }
        if let Some(env) = &self.env {
            let e = env.display().to_string();
            a.extend([
                s("--dir"),
                s("/bin"),
                s("--symlink"),
                s(&format!("{e}/bin/sh")),
                s("/bin/sh"),
            ]);
            a.extend([
                s("--dir"),
                s("/usr/bin"),
                s("--symlink"),
                s(&format!("{e}/bin/env")),
                s("/usr/bin/env"),
            ]);
            // Nix's gcc only knows the C library's headers; point it, ld and pkg-config at the
            // environment's libraries (zlib, OpenSSL, ...), and programs built here at them too.
            let (inc, lib) = (format!("{e}/include"), format!("{e}/lib"));
            for (k, v) in [
                ("C_INCLUDE_PATH", inc.clone()),
                ("CPLUS_INCLUDE_PATH", inc),
                ("LIBRARY_PATH", lib.clone()),
                ("LD_RUN_PATH", lib.clone()),
                (
                    "PKG_CONFIG_PATH",
                    format!("{lib}/pkgconfig:{e}/share/pkgconfig"),
                ),
            ] {
                a.extend([s("--setenv"), s(k), s(&v)]);
            }
            let certs = env.join("etc/ssl/certs/ca-bundle.crt");
            if certs.exists() {
                let c = certs.display().to_string();
                for k in ["SSL_CERT_FILE", "NIX_SSL_CERT_FILE", "REQUESTS_CA_BUNDLE"] {
                    a.extend([s("--setenv"), s(k), s(&c)]);
                }
            }
        }
        if l.network == Network::Off {
            a.push(s("--unshare-net"));
        } else {
            a.extend([
                s("--ro-bind-try"),
                s("/etc/resolv.conf"),
                s("/etc/resolv.conf"),
            ]);
        }
        let shell = match &self.env {
            Some(e) => format!("{}/bin/bash", e.display()),
            None => "/bin/bash".into(),
        };
        a.extend([
            s("--"),
            s(&shell),
            s("--noprofile"),
            s("--norc"),
            s("-c"),
            s(&format!("{}\n{command}", prologue(l))),
        ]);
        if l.network == Network::Internet {
            if let Some(pasta) = self.pasta() {
                let mut pre = vec![
                    p(&pasta),
                    s("--config-net"),
                    s("--quiet"),
                    s("--no-map-gw"),
                    s("--"),
                ];
                pre.append(&mut a);
                a = pre;
            }
        }
        if self.systemd_scope_works() {
            if let Ok(run) = which::which("systemd-run") {
                let mut pre = vec![p(&run)];
                for x in ["--user", "--scope", "--quiet", "--collect"] {
                    pre.push(s(x));
                }
                for prop in [
                    format!("MemoryMax={}M", l.memory_mb as i64),
                    "MemorySwapMax=0".into(),
                    format!("CPUQuota={}%", (l.cpu_cores * 100.0) as i64),
                    format!("TasksMax={}", l.max_processes as i64),
                ] {
                    pre.extend([s("-p"), s(&prop)]);
                }
                pre.push(s("--"));
                pre.append(&mut a);
                a = pre;
            }
        }
        a
    }

    /// CPUs to pin a sandbox to: ceil(cores) of those this server may use, taking turns, so
    /// that two sandboxes don't share one CPU while others sit idle. `None`: all of them.
    fn pick_cpus(&self, cores: f64) -> Option<Vec<usize>> {
        let allowed = rustix::thread::sched_getaffinity(None).ok()?;
        let allowed: Vec<usize> = (0..rustix::thread::CpuSet::MAX_CPU)
            .filter(|c| allowed.is_set(*c))
            .collect();
        let n = if cores > 0.0 {
            cores.ceil() as usize
        } else {
            allowed.len()
        };
        if n >= allowed.len() {
            return None;
        }
        let start = self.next_cpu.fetch_add(n, Ordering::Relaxed);
        Some(
            (0..n)
                .map(|i| allowed[(start + i) % allowed.len()])
                .collect(),
        )
    }
}

/// The rlimits, set by the sandbox's shell before it runs the command. CPU: a soft limit
/// (SIGXCPU) and 5 s later a hard one. Data, not address space, with 1 GB of headroom:
/// runtimes like V8 and the JVM reserve far more than they use. The process limit counts only
/// the sandbox's processes here, inside its own user namespace.
fn prologue(l: &Limits) -> String {
    let cpu = l.cpu_seconds as i64;
    let data_kb = (l.memory_mb as i64) * 1024 + 1024 * 1024;
    let file_kb = (l.max_file_mb as i64) * 1024;
    let nproc = l.max_processes as i64;
    format!(
        "ulimit -t {} && ulimit -S -t {cpu} && ulimit -d {data_kb} && ulimit -f {file_kb} && ulimit -n 1024 && \
         ulimit -c 0 && ulimit -u {nproc} || exit 126",
        cpu + 5
    )
}

/// What bwrap, pasta and systemd-run need from the server's environment; the sandbox itself
/// gets none of it (`--clearenv`).
fn host_env() -> Vec<(String, String)> {
    ["PATH", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect()
}

fn run_with_deadline(mut cmd: std::process::Command, limit: Duration) -> bool {
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if t0.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Keeps the thread that started the sandbox alive while it runs: bwrap's
/// `--die-with-parent` watches that thread, not the process. Dropping it lets the thread end
/// (and bwrap with it, if it is still there).
struct Keeper(#[allow(dead_code)] std::sync::mpsc::Sender<()>);

/// Starts the command from a thread of its own, pinned to `cpus` and niced, so the sandbox
/// inherits both from its first instruction (no window where it runs unlimited). Also places
/// the child in its isolated OOM-group cgroup (when delegated) and sets `oom_score_adj=1000`.
async fn spawn_pinned(
    mut cmd: tokio::process::Command,
    cpus: Option<Vec<usize>>,
    cgroup_path: Option<PathBuf>,
) -> std::io::Result<(tokio::process::Child, Keeper)> {
    let handle = tokio::runtime::Handle::current();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("sandbox".into())
        .spawn(move || {
            let _rt = handle.enter();
            if let Some(cpus) = cpus {
                let mut set = rustix::thread::CpuSet::new();
                for c in cpus {
                    set.set(c);
                }
                let _ = rustix::thread::sched_setaffinity(None, &set);
            }
            let _ = rustix::process::nice(5);
            let spawned = cmd.spawn();
            if let Ok(ref child) = spawned {
                if let Some(pid) = child.id() {
                    jardin_core::cgroup::set_oom_score_adj(
                        pid,
                        jardin_core::cgroup::SANDBOX_OOM_SCORE_ADJ,
                    );
                    if let Some(ref cg) = cgroup_path {
                        let _ = std::fs::write(cg.join("cgroup.procs"), format!("{pid}\n"));
                    }
                }
            }
            drop(cmd);
            let _ = tx.send(spawned);
            let _ = stop_rx.recv();
        })?;
    let child = rx
        .await
        .map_err(|_| std::io::Error::other("the sandbox's thread stopped"))??;
    Ok((child, Keeper(stop_tx)))
}

/// Kills the whole sandbox tree if the run is dropped half-way (a timeout, say).
struct KillOnDrop(Option<i32>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            procs::kill_tree(pid);
        }
    }
}

/// One output stream, cut in the middle when it is longer than the limit.
#[derive(Default)]
struct Output {
    text: String,
    total: usize,
}

async fn read_stream(mut r: impl AsyncRead + Unpin, limit: usize) -> Output {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 65536];
    let mut total = 0usize;
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                total += n;
                if buf.len() < limit * 2 {
                    let room = limit * 2 - buf.len();
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if total > limit && text.chars().count() > limit {
        let half = limit / 2;
        text = format!(
            "{}\n…[{} bytes cut]…\n{}",
            pyfmt::take_chars(&text, half),
            total - limit,
            pyfmt::last_chars(&text, half)
        );
    }
    Output { text, total }
}

/// Runs `command` in the workspace `ws` and returns what the model gets:
/// `{"exit_code", "stdout", "stderr", "seconds", "cpu_seconds", "peak_memory_mb"}`, with
/// `"killed"` when a limit stopped it and `"note"` when output was cut.
pub async fn run(
    env: &SandboxEnv,
    ws: &Path,
    etc: &Path,
    command: &str,
    stdin: &str,
    l: &Limits,
    timeout: Option<f64>,
) -> Result<Value, ToolError> {
    let bwrap = env
        .bwrap()
        .ok_or_else(|| ToolError::runtime("bubblewrap (bwrap) isn't installed"))?;
    let wall = timeout
        .filter(|t| *t > 0.0)
        .unwrap_or(l.timeout)
        .min(l.timeout);
    let mem_limit = (l.memory_mb * 1024.0 * 1024.0) as u64;
    let cpu_limit = l.cpu_seconds;
    let max_procs = l.max_processes as usize + 3; // bwrap, its init and the shell
    let args = env.command(&bwrap, ws, command, l, etc);
    let cgroup = jardin_core::cgroup::SandboxCgroup::create("tool", "sh", Some(mem_limit));
    let mut cmd = tokio::process::Command::new(&args[0]);
    cmd.args(&args[1..]).env_clear().envs(host_env());
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.process_group(0).kill_on_drop(true);
    let t0 = Instant::now();
    let (mut child, keeper) = spawn_pinned(
        cmd,
        env.pick_cpus(l.cpu_cores),
        cgroup.as_ref().map(|c| c.path().to_path_buf()),
    )
    .await
    .map_err(|e| ToolError::runtime(format!("couldn't start bwrap: {e}")))?;
    let root = child.id().map(|p| p as i32);
    let _kill = KillOnDrop(root);
    let limit = (l.output_kb as usize) * 1024;
    let out = tokio::spawn(read_stream(child.stdout.take().expect("piped"), limit));
    let err = tokio::spawn(read_stream(child.stderr.take().expect("piped"), limit));
    // Written on the side, so a command that doesn't read its input can't stall the watchdog.
    if let Some(mut w) = child.stdin.take() {
        let data = stdin.as_bytes().to_vec();
        tokio::spawn(async move {
            if !data.is_empty() {
                let _ = w.write_all(&data).await;
            }
        });
    }
    let (mut killed, mut peak_rss, mut cpu): (Option<String>, u64, f64) = (None, 0, 0.0);
    let status = loop {
        if let Ok(st) = tokio::time::timeout(Duration::from_millis(100), child.wait()).await {
            break st.ok();
        }
        let Some(pid) = root else { break None };
        let pids = procs::tree(pid);
        let (rss, c) = procs::usage(&pids);
        cpu = c;
        peak_rss = peak_rss.max(rss);
        killed = if pids.len() > max_procs {
            Some(format!("process limit ({})", max_procs - 3))
        } else if rss > mem_limit {
            Some(format!("memory limit ({} MB)", l.memory_mb as i64))
        } else if cpu > cpu_limit {
            Some(format!("CPU time limit ({} s)", pyfmt::g(cpu_limit)))
        } else if t0.elapsed().as_secs_f64() > wall {
            Some(format!("time limit ({} s)", pyfmt::g(wall)))
        } else {
            None
        };
        if killed.is_some() {
            procs::kill_tree(pid);
            if let Some(ref cg) = cgroup {
                cg.kill_all();
            }
            break child.wait().await.ok();
        }
    };
    drop(keeper);
    let cgroup_oom = cgroup.as_ref().is_some_and(|c| c.oom_killed());
    drop(cgroup);
    let collect = |h: tokio::task::JoinHandle<Output>| async move {
        tokio::time::timeout(Duration::from_secs(5), h)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };
    let (stdout, stderr) = (collect(out).await, collect(err).await);
    // Killed by a signal: the command itself (negative), or a process bash ran (128 + signal).
    use std::os::unix::process::ExitStatusExt;
    let code: Option<i64> = status.and_then(|s| {
        s.code()
            .map(i64::from)
            .or_else(|| s.signal().map(|g| -i64::from(g)))
    });
    if killed.is_none() && cgroup_oom {
        killed = Some(format!("memory limit ({} MB)", l.memory_mb as i64));
    }
    if killed.is_none() {
        if let Some(code) = code {
            let sig = if code < 0 {
                -code
            } else if 128 < code && code < 160 {
                code - 128
            } else {
                0
            };
            killed = match sig as i32 {
                libc_sig::SIGXCPU => Some(format!("CPU time limit ({} s)", pyfmt::g(cpu_limit))),
                libc_sig::SIGKILL => Some("killed (out of memory?)".into()),
                _ => None,
            };
            if sig as i32 == libc_sig::SIGXFSZ || stderr.text.contains("File size limit exceeded") {
                killed = Some(format!("file size limit ({} MB)", l.max_file_mb as i64));
            }
        }
    }
    let round = |x: f64, d: i32| {
        let f = 10f64.powi(d);
        (x * f).round() / f
    };
    let mut result = Map::new();
    result.insert("exit_code".into(), json!(code));
    result.insert("stdout".into(), json!(stdout.text));
    result.insert("stderr".into(), json!(stderr.text));
    result.insert(
        "seconds".into(),
        json!(round(t0.elapsed().as_secs_f64(), 2)),
    );
    result.insert("cpu_seconds".into(), json!(round(cpu, 2)));
    result.insert(
        "peak_memory_mb".into(),
        json!(round(peak_rss as f64 / 1048576.0, 1)),
    );
    if let Some(k) = killed {
        result.insert("killed".into(), json!(format!("stopped: {k}")));
    }
    if stdout.total > limit || stderr.total > limit {
        let kb = limit / 1024;
        result.insert(
            "note".into(),
            json!(format!(
                "output over {kb} KB was cut in the middle; write it to a file and read parts"
            )),
        );
    }
    Ok(Value::Object(result))
}

/// Signal numbers (Linux), without pulling in libc for three constants.
mod libc_sig {
    pub const SIGKILL: i32 = 9;
    pub const SIGXCPU: i32 = 24;
    pub const SIGXFSZ: i32 = 25;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits {
            cpu_seconds: 60.0,
            cpu_cores: 1.0,
            memory_mb: 8192.0,
            timeout: 120.0,
            max_processes: 256.0,
            max_file_mb: 512.0,
            tmp_mb: 256.0,
            output_kb: 32.0,
            network: Network::Off,
        }
    }

    #[test]
    fn the_prologue_sets_every_limit() {
        let p = prologue(&limits());
        assert_eq!(
            p,
            "ulimit -t 65 && ulimit -S -t 60 && ulimit -d 9437184 && ulimit -f 524288 && ulimit -n 1024 && \
             ulimit -c 0 && ulimit -u 256 || exit 126"
        );
    }

    #[tokio::test]
    async fn long_output_is_cut_in_the_middle() {
        let data = format!("{}{}", "a".repeat(3000), "b".repeat(3000));
        let o = read_stream(data.as_bytes(), 1000).await;
        assert_eq!(o.total, 6000);
        // At most twice the limit is kept, then the middle is cut.
        assert!(
            o.text.starts_with(&"a".repeat(500)) && o.text.ends_with(&"a".repeat(500)),
            "{}",
            o.text.len()
        );
        assert!(o.text.contains("\n…[5000 bytes cut]…\n"));
        let short = read_stream(&b"hi"[..], 1000).await;
        assert_eq!((short.text.as_str(), short.total), ("hi", 2));
    }
}
