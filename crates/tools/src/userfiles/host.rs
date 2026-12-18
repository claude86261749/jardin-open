//! The Python side of the user's tool files: `python/host.py`, run as a child process that
//! speaks JSON lines over stdin and stdout.
//!
//! - **Describing** ([`HostProgram::describe`]) runs a short-lived copy that imports the files
//!   and prints one line per file. A file whose import hangs is given up on after
//!   [`DESCRIBE_LIMIT`] and the rest are described by a fresh copy, so one bad file can't stop
//!   the others (or the server: the Python server imported them in its own process).
//! - **Calls** ([`HostPool::call`]) go to long-lived copies, one call at a time each, kept for
//!   the next call while no tool file changes. When a call runs past its time limit the caller
//!   drops the future, which kills that copy and every process it started; the next call gets
//!   a fresh copy. (The Python server could only leave a timed-out thread running.)
//!
//! The copies run with the user's own permissions and environment, outside any sandbox:
//! tool files are the user's own code and always ran that way.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::toolset::FunctionSpec;

/// How long importing one tool file may take.
pub const DESCRIBE_LIMIT: Duration = Duration::from_secs(30);
/// Idle copies kept for the next calls.
const KEEP_IDLE: usize = 4;
/// How much of a copy's stderr is kept for error messages.
const STDERR_TAIL: usize = 2000;

pub const HOST_PY: &str = include_str!("../../python/host.py");

/// One function of a tool file, as `host.py` described it.
#[derive(Debug, Clone, Deserialize)]
pub struct HostFunction {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(default)]
    pub takes_ctx: bool,
    /// The function's own time limit (`f.timeout = 300` in the file), in seconds.
    #[serde(default)]
    pub timeout: Option<f64>,
}

impl HostFunction {
    pub fn spec(&self) -> FunctionSpec {
        FunctionSpec {
            name: self.name.clone(),
            description: self.description.clone(),
            parameters: self.parameters.clone(),
        }
    }
}

/// What importing one tool file gave.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Described {
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub functions: Vec<HostFunction>,
}

impl Described {
    fn failed(file: &str, error: String) -> Self {
        Self {
            file: file.into(),
            error: Some(error),
            ..Default::default()
        }
    }
}

/// The answer to one call.
#[derive(Debug, Clone, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub response: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub files: Vec<AnswerFile>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AnswerFile {
    pub name: String,
    pub mime: String,
    pub b64: String,
}

/// How to start `host.py`: the interpreter, the script and the tools folder.
#[derive(Debug, Clone)]
pub struct HostProgram {
    pub python: Option<PathBuf>,
    pub script: PathBuf,
    pub folder: PathBuf,
    /// How long importing one file may take ([`DESCRIBE_LIMIT`]).
    pub describe_limit: Duration,
}

impl HostProgram {
    /// Writes `host.py` into its own folder under the data folder (so nothing else sits on
    /// its `sys.path[0]`) and finds Python: `$JARDIN_PYTHON`, or `python3` on PATH.
    pub fn install(data: &Path, folder: &Path) -> anyhow::Result<Self> {
        let dir = data.join("tool-host");
        std::fs::create_dir_all(&dir)?;
        let script = dir.join("host.py");
        if std::fs::read_to_string(&script).ok().as_deref() != Some(HOST_PY) {
            let tmp = dir.join("host.py.tmp");
            std::fs::write(&tmp, HOST_PY)?;
            std::fs::rename(&tmp, &script)?;
        }
        let python = std::env::var_os("JARDIN_PYTHON")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| which::which("python3").ok());
        Ok(Self {
            python,
            script,
            folder: folder.to_path_buf(),
            describe_limit: DESCRIBE_LIMIT,
        })
    }

    fn missing_python() -> String {
        "RuntimeError: Python wasn't found (python3 on PATH, or JARDIN_PYTHON); tool files need it"
            .into()
    }

    fn std_command(&self, python: &Path) -> std::process::Command {
        let mut cmd = std::process::Command::new(python);
        cmd.arg(&self.script).arg(&self.folder);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    /// Imports the files and describes their functions, one result per file, in order.
    /// Blocking: it runs in the caller's thread (the registry's sync methods need it).
    pub fn describe(&self, files: &[String]) -> Vec<Described> {
        let Some(python) = &self.python else {
            return files
                .iter()
                .map(|f| Described::failed(f, Self::missing_python()))
                .collect();
        };
        let mut todo: VecDeque<String> = files.iter().cloned().collect();
        let mut out = Vec::new();
        while !todo.is_empty() {
            self.describe_some(python, &mut todo, &mut out);
        }
        out
    }

    /// One copy of the host describes files from the front of `todo` until it is done, or
    /// until a file takes too long or the copy dies (that file gets the error).
    fn describe_some(&self, python: &Path, todo: &mut VecDeque<String>, out: &mut Vec<Described>) {
        let mut child = match self.std_command(python).spawn() {
            Ok(c) => c,
            Err(e) => {
                for f in todo.drain(..) {
                    out.push(Described::failed(
                        &f,
                        format!("RuntimeError: couldn't start {}: {e}", python.display()),
                    ));
                }
                return;
            }
        };
        let request = json!({"op": "describe", "files": todo.iter().collect::<Vec<_>>()});
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "{request}");
        }
        let tail = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let tail = tail.clone();
            std::thread::spawn(move || drain_stderr_blocking(stderr, &tail));
        }
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        while let Some(file) = todo.front().cloned() {
            match rx.recv_timeout(self.describe_limit) {
                Ok(line) => {
                    let Ok(d) = serde_json::from_str::<Described>(&line) else {
                        continue;
                    };
                    if let Some(i) = todo.iter().position(|f| *f == d.file) {
                        todo.remove(i);
                        out.push(d);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    todo.pop_front();
                    let secs = crate::pyfmt::g(self.describe_limit.as_secs_f64());
                    out.push(Described::failed(
                        &file,
                        format!("TimeoutError: loading took longer than {secs} seconds"),
                    ));
                    break;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    todo.pop_front();
                    let why = last_line(&tail);
                    out.push(Described::failed(
                        &file,
                        format!("RuntimeError: the tool host stopped while loading it{why}"),
                    ));
                    break;
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn drain_stderr_blocking(stderr: std::process::ChildStderr, tail: &Mutex<String>) {
    for line in std::io::BufReader::new(stderr).lines() {
        let Ok(line) = line else { break };
        tracing::debug!(target: "jardin_tools::host", "{line}");
        push_tail(tail, &line);
    }
}

fn push_tail(tail: &Mutex<String>, line: &str) {
    let mut t = tail.lock().unwrap_or_else(|p| p.into_inner());
    t.push_str(line);
    t.push('\n');
    if t.len() > STDERR_TAIL * 2 {
        let cut = t.len() - STDERR_TAIL;
        let cut = (cut..t.len())
            .find(|i| t.is_char_boundary(*i))
            .unwrap_or(t.len());
        t.drain(..cut);
    }
}

fn last_line(tail: &Mutex<String>) -> String {
    let t = tail.lock().unwrap_or_else(|p| p.into_inner());
    match t.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(l) => format!(": {}", crate::pyfmt::take_chars(l.trim(), 300)),
        None => String::new(),
    }
}

/// A running copy of `host.py` that answers calls. Dropping it kills it and the processes
/// it started (its process group).
struct HostProc {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: BufReader<tokio::process::ChildStdout>,
    tail: Arc<Mutex<String>>,
    generation: u64,
    next_id: u64,
}

impl Drop for HostProc {
    fn drop(&mut self) {
        if let Some(pid) = self
            .child
            .id()
            .and_then(|p| rustix::process::Pid::from_raw(p as i32))
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = self.child.start_kill();
    }
}

/// The copies of `host.py` that answer calls.
pub struct HostPool {
    program: HostProgram,
    inner: Mutex<PoolInner>,
}

#[derive(Default)]
struct PoolInner {
    generation: u64,
    idle: Vec<HostProc>,
}

/// One call, as `host.py` reads it.
pub struct CallRequest<'a> {
    pub file: &'a str,
    pub name: &'a str,
    pub args: &'a serde_json::Map<String, Value>,
    pub chat_id: &'a str,
    pub settings: &'a serde_json::Map<String, Value>,
}

impl HostPool {
    pub fn new(program: HostProgram) -> Self {
        Self {
            program,
            inner: Mutex::new(PoolInner::default()),
        }
    }

    pub fn program(&self) -> &HostProgram {
        &self.program
    }

    /// A tool file changed: copies that imported the old files aren't used again.
    pub fn retire(&self, generation: u64) {
        let old = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.generation = generation;
            std::mem::take(&mut inner.idle)
        };
        drop(old); // kills them
    }

    /// Stops every idle copy (the server is stopping).
    pub fn shutdown(&self) {
        let old = std::mem::take(&mut self.inner.lock().unwrap_or_else(|p| p.into_inner()).idle);
        drop(old);
    }

    fn spawn(&self, generation: u64) -> Result<HostProc, String> {
        let python = self
            .program
            .python
            .as_ref()
            .ok_or_else(HostProgram::missing_python)?;
        let mut cmd = tokio::process::Command::new(python);
        cmd.arg(&self.program.script).arg(&self.program.folder);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own process group, so that killing it also kills what the tool started.
        cmd.process_group(0).kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("RuntimeError: couldn't start {}: {e}", python.display()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("RuntimeError: the tool host has no pipes".into());
        };
        let tail = Arc::new(Mutex::new(String::new()));
        let t = tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "jardin_tools::host", "{line}");
                push_tail(&t, &line);
            }
        });
        Ok(HostProc {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            tail,
            generation,
            next_id: 1,
        })
    }

    fn take(&self) -> Result<HostProc, String> {
        let generation = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(p) = inner.idle.pop() {
                return Ok(p);
            }
            inner.generation
        };
        self.spawn(generation)
    }

    fn give_back(&self, proc_: HostProc) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if proc_.generation == inner.generation && inner.idle.len() < KEEP_IDLE {
            inner.idle.push(proc_);
        }
    }

    /// Runs one call in a copy of the host. Cancel-safe: dropping the future kills the copy.
    /// `Err` is a message for the model (the host couldn't run the call at all).
    pub async fn call(&self, req: CallRequest<'_>) -> Result<Answer, String> {
        let mut p = self.take()?;
        let id = p.next_id;
        p.next_id += 1;
        let msg = json!({"op": "call", "id": id, "file": req.file, "name": req.name, "args": req.args,
                         "chat_id": req.chat_id, "settings": req.settings});
        let mut line = msg.to_string();
        line.push('\n');
        let mut answer = String::new();
        let io = async {
            p.stdin.write_all(line.as_bytes()).await?;
            p.stdin.flush().await?;
            p.stdout.read_line(&mut answer).await
        };
        match io.await {
            Ok(n) if n > 0 => {
                let parsed: Answer = serde_json::from_str(answer.trim_end()).map_err(|e| {
                    format!("RuntimeError: the tool host's answer isn't readable: {e}")
                })?;
                self.give_back(p);
                Ok(parsed)
            }
            _ => {
                // It died: a tool called os._exit(), crashed the interpreter, or was killed.
                let status = p
                    .child
                    .wait()
                    .await
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default();
                Err(format!(
                    "RuntimeError: the tool host stopped while running {}{status}{}",
                    req.name,
                    last_line(&p.tail)
                ))
            }
        }
    }
}
