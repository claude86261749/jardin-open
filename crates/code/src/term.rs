//! A running agent: its terminal, the clients watching it, and the only way to type into it.
//!
//! The agent runs in a pseudo-terminal of its own. One thread reads what it draws (kept as
//! scrollback for clients that come later, fed to a screen model for its state, and sent to
//! every client). One thread writes to it, and nothing else does.
//!
//! **Input is only [`HumanInput`], or an alarm's firing.** [`Term::write`] takes a `HumanInput`,
//! which only the server's UI WebSocket handler can make, and [`Term::write_alarm`] an
//! [`AlarmInput`], which only an alarm a person set can make (see jardin-provenance): nothing
//! else reaches the writer. Every write is complete (the old server wrote without waiting and
//! dropped what didn't fit: a long message reached the agent cut off), and is recorded in the
//! session's input ledger with the bytes actually written.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a chat/alarm write waits for the agent's PTY to accept it before giving up.
const WRITE_TIMEOUT: Duration = Duration::from_secs(6);
/// Write chunk size so a cancelled/timed-out large message stops before sending Enter.
const WRITE_CHUNK: usize = 4096;

use jardin_agents::AnyConversation;
use jardin_provenance::{AlarmGrant, AlarmInput, HumanInput, InputClass, Ledger, PeerInput};
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot, watch};

use crate::consts::SCROLLBACK;

/// What the writer thread does with one input.
enum Job {
    /// The bytes as they are (keys, a paste, a terminal's reply).
    Raw(Vec<u8>),
    /// A message: the bytes, then Enter a moment later, as a person pasting then pressing it.
    Message(Vec<u8>),
    /// Keys one by one with a moment between them (an option chosen with the arrows).
    Keys(Vec<Vec<u8>>),
}

type Reply = oneshot::Sender<std::io::Result<Vec<u8>>>;
type WriteReq = (Job, Arc<AtomicBool>, Reply);

/// How the agent is started.
pub struct Spawn {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub cols: u16,
    pub rows: u16,
}

/// The browser-facing cache is separate from the file reader. A new WebSocket
/// can take the latest window without waiting on a file read or input reconciliation.
#[derive(Default)]
pub struct History {
    pub name: Option<String>,
    pub by_id: HashMap<String, i64>,
    pub by_seq: std::collections::BTreeMap<i64, Value>,
}

pub struct Term {
    pub sid: String,
    pub folder: PathBuf,
    pub agent: String,
    pub account: Option<String>,
    pub started: f64,
    size: Mutex<(u16, u16)>,
    parser: Arc<Mutex<vt100::Parser>>,
    scroll: Arc<Mutex<Vec<u8>>>,
    output: broadcast::Sender<Arc<Vec<u8>>>,
    events: broadcast::Sender<Arc<Value>>,
    pub state: Mutex<Value>,
    writer: std::sync::mpsc::Sender<WriteReq>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    pid: Option<u32>,
    cgroup: Mutex<Option<jardin_core::cgroup::SandboxCgroup>>,
    exit: watch::Receiver<Option<Option<i32>>>,
    ledger: Mutex<Ledger>,
    pub stopping: AtomicBool,
    pub reason: Mutex<Option<String>>,
    pub guard: tokio::sync::Mutex<Option<crate::guard::GuardSession>>,
    pub log: Mutex<crate::LogFollow>,
    pub conv: Mutex<Option<AnyConversation>>,
    pub steps: Mutex<History>,
    pub clients: AtomicUsize,
    pub watch: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub unmatched: AtomicUsize,
}

impl Term {
    /// Starts the agent in a terminal of its own.
    pub fn spawn(
        sid: &str,
        folder: &Path,
        agent: &str,
        account: Option<String>,
        how: Spawn,
    ) -> anyhow::Result<Arc<Term>> {
        let pty = portable_pty::native_pty_system();
        let pair = pty.openpty(PtySize {
            rows: how.rows,
            cols: how.cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let cgroup = jardin_core::cgroup::SandboxCgroup::create("session", sid, None);
        let mut cmd = CommandBuilder::new(&how.program);
        cmd.args(&how.args);
        cmd.env_clear();
        for (k, v) in &how.env {
            cmd.env(k, v);
        }
        cmd.env(
            "JARDIN_OOM_SCORE_ADJ",
            jardin_core::cgroup::SANDBOX_OOM_SCORE_ADJ.to_string(),
        );
        if let Some(ref cg) = cgroup {
            cmd.env("JARDIN_SANDBOX_CGROUP", cg.path().as_os_str());
        }
        cmd.cwd(&how.cwd);
        let mut child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let pid = child.process_id();
        if let Some(p) = pid {
            jardin_core::cgroup::set_oom_score_adj(p, jardin_core::cgroup::SANDBOX_OOM_SCORE_ADJ);
            if let Some(ref cg) = cgroup {
                let _ = cg.add_pid(p);
            }
        }
        let mut reader = pair.master.try_clone_reader()?;
        let mut out = pair.master.take_writer()?;

        let (exit_tx, exit) = watch::channel(None);
        std::thread::Builder::new()
            .name(format!("wait-{sid}"))
            .spawn(move || {
                let code = child.wait().ok().map(|s| s.exit_code() as i32);
                let _ = exit_tx.send(Some(code));
            })?;

        let (writer, jobs) = std::sync::mpsc::channel::<WriteReq>();
        std::thread::Builder::new()
            .name(format!("write-{sid}"))
            .spawn(move || {
                let write_chunked = |out: &mut Box<dyn Write + Send>,
                                     bytes: &[u8],
                                     cancelled: &AtomicBool|
                 -> std::io::Result<bool> {
                    for chunk in bytes.chunks(WRITE_CHUNK) {
                        if cancelled.load(Ordering::Acquire) {
                            return Ok(false);
                        }
                        out.write_all(chunk)?;
                    }
                    out.flush()?;
                    Ok(!cancelled.load(Ordering::Acquire))
                };
                for (job, cancelled, reply) in jobs {
                    if cancelled.load(Ordering::Acquire) {
                        let _ = reply.send(Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "write timed out before starting",
                        )));
                        continue;
                    }
                    let r = (|| -> std::io::Result<Vec<u8>> {
                        match job {
                            Job::Raw(b) => {
                                if !write_chunked(&mut out, &b, &cancelled)? {
                                    return Err(std::io::Error::new(
                                        std::io::ErrorKind::TimedOut,
                                        "write timed out",
                                    ));
                                }
                                Ok(b)
                            }
                            Job::Message(b) => {
                                if !write_chunked(&mut out, &b, &cancelled)? {
                                    return Err(std::io::Error::new(
                                        std::io::ErrorKind::TimedOut,
                                        "write timed out before Enter",
                                    ));
                                }
                                std::thread::sleep(Duration::from_millis(50));
                                if cancelled.load(Ordering::Acquire) {
                                    return Err(std::io::Error::new(
                                        std::io::ErrorKind::TimedOut,
                                        "write timed out before Enter",
                                    ));
                                }
                                out.write_all(b"\r")?;
                                out.flush()?;
                                let mut all = b;
                                all.push(b'\r');
                                Ok(all)
                            }
                            Job::Keys(keys) => {
                                let mut all = Vec::new();
                                for (i, k) in keys.iter().enumerate() {
                                    if cancelled.load(Ordering::Acquire) {
                                        return Err(std::io::Error::new(
                                            std::io::ErrorKind::TimedOut,
                                            "write timed out",
                                        ));
                                    }
                                    if i > 0 {
                                        std::thread::sleep(Duration::from_millis(30));
                                    }
                                    out.write_all(k)?;
                                    out.flush()?;
                                    all.extend_from_slice(k);
                                }
                                Ok(all)
                            }
                        }
                    })();
                    let _ = reply.send(r);
                }
            })?;

        let parser = Arc::new(Mutex::new(vt100::Parser::new(how.rows, how.cols, 0)));
        let scroll = Arc::new(Mutex::new(Vec::with_capacity(64 << 10)));
        let (output, _) = broadcast::channel(1024);
        let (events, _) = broadcast::channel(256);
        {
            let (parser, scroll, output) = (parser.clone(), scroll.clone(), output.clone());
            std::thread::Builder::new()
                .name(format!("read-{sid}"))
                .spawn(move || {
                    let mut buf = vec![0u8; 64 << 10];
                    loop {
                        let n = match reader.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        let data = buf[..n].to_vec();
                        {
                            let mut s = scroll.lock().unwrap_or_else(|e| e.into_inner());
                            s.extend_from_slice(&data);
                            if s.len() > SCROLLBACK {
                                let cut = s.len() - SCROLLBACK;
                                s.drain(..cut);
                            }
                        }
                        parser
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .process(&data);
                        let _ = output.send(Arc::new(data));
                    }
                })?;
        }

        let ledger = Ledger::open(&folder.join("inputs.jsonl"))?;
        Ok(Arc::new(Term {
            sid: sid.to_string(),
            folder: folder.to_path_buf(),
            agent: agent.to_string(),
            account,
            started: jardin_core::time::now(),
            size: Mutex::new((how.cols, how.rows)),
            parser,
            scroll,
            output,
            events,
            state: Mutex::new(json!({"state": "starting", "detail": null})),
            writer,
            master: Mutex::new(pair.master),
            pid,
            cgroup: Mutex::new(cgroup),
            exit,
            ledger: Mutex::new(ledger),
            stopping: AtomicBool::new(false),
            reason: Mutex::new(None),
            guard: tokio::sync::Mutex::new(None),
            log: Mutex::new(crate::LogFollow::default()),
            conv: Mutex::new(None),
            steps: Mutex::new(History::default()),
            clients: AtomicUsize::new(0),
            watch: Mutex::new(None),
            unmatched: AtomicUsize::new(0),
        }))
    }

    /// The agent's exit code, once it has exited (Some(None): killed by a signal).
    pub fn exited(&self) -> Option<Option<i32>> {
        *self.exit.borrow()
    }

    pub async fn wait_exit(&self, within: Duration) -> bool {
        let mut rx = self.exit.clone();
        tokio::time::timeout(within, rx.wait_for(Option::is_some))
            .await
            .is_ok()
    }

    pub fn running(&self) -> bool {
        self.exited().is_none()
    }

    /// Signals the agent's whole process group (it is its session's leader).
    pub fn signal(&self, sig: rustix::process::Signal) {
        if let Some(pid) = self
            .pid
            .and_then(|p| rustix::process::Pid::from_raw(p as i32))
        {
            let _ = rustix::process::kill_process_group(pid, sig);
        }
    }

    /// Force-kills every process in this session's delegated cgroup, if it has one.
    pub fn kill_cgroup(&self) {
        if let Some(cg) = self.cgroup.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            cg.kill_all();
        }
    }

    /// Returns whether this session's cgroup recorded an OOM kill, then cleans up and removes the
    /// cgroup directory so no processes or empty cgroups linger after the session ends.
    pub fn finish_cgroup(&self) -> bool {
        let Some(cg) = self.cgroup.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return false;
        };
        let oom = cg.oom_killed();
        cg.cleanup();
        oom
    }

    /// The screen's lines, top to bottom.
    pub fn lines(&self) -> Vec<String> {
        let p = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        let (_, cols) = p.screen().size();
        p.screen().rows(0, cols).collect()
    }

    /// Whether the agent switched on bracketed paste, and application cursor keys.
    pub fn modes(&self) -> (bool, bool) {
        let p = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        (
            p.screen().bracketed_paste(),
            p.screen().application_cursor(),
        )
    }

    pub fn scrollback(&self) -> Vec<u8> {
        self.scroll
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn subscribe_output(&self) -> broadcast::Receiver<Arc<Vec<u8>>> {
        self.output.subscribe()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Arc<Value>> {
        self.events.subscribe()
    }

    /// A message to every client of this terminal.
    pub fn tell(&self, msg: Value) {
        let _ = self.events.send(Arc::new(msg));
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let cols = cols.clamp(20, 400);
        let rows = rows.clamp(5, 200);
        let mut size = self.size.lock().unwrap_or_else(|e| e.into_inner());
        if *size == (cols, rows) {
            return;
        }
        *size = (cols, rows);
        let _ = self
            .master
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        self.parser
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .screen_mut()
            .set_size(rows, cols);
    }

    /// Writes what a person did into the agent's terminal, whole, and records it. `how` is
    /// what the session made of it: the bytes as typed, a message pasted then Enter, or keys
    /// for a choice.
    pub(crate) async fn write(&self, input: HumanInput, how: Written) -> anyhow::Result<()> {
        if input.session() != self.sid {
            anyhow::bail!("that input is for another session");
        }
        if !self.running() {
            anyhow::bail!("The session isn't running");
        }
        let job = match how {
            Written::AsIs => Job::Raw(input.data().to_vec()),
            Written::Message(bytes) => Job::Message(bytes),
            Written::Keys(keys) => Job::Keys(keys),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = oneshot::channel();
        self.writer
            .send((job, cancelled.clone(), tx))
            .map_err(|_| anyhow::anyhow!("The session isn't running"))?;
        let written = match tokio::time::timeout(WRITE_TIMEOUT, rx).await {
            Ok(res) => res.map_err(|_| anyhow::anyhow!("The session isn't running"))??,
            Err(_) => {
                cancelled.store(true, Ordering::Release);
                anyhow::bail!(
                    "The agent isn't reading its terminal right now — check the conversation before resending"
                );
            }
        };
        let entry = self
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(&input, &written)?;
        tracing::debug!(session = %self.sid, seq = entry.seq, class = ?entry.class, len = entry.len, "input written");
        Ok(())
    }

    /// Records a person setting an alarm in this session's ledger (nothing is written to the
    /// terminal) and gives the alarm's grant.
    pub(crate) fn set_alarm(
        &self,
        input: HumanInput,
        every: f64,
        recurring: bool,
        max_fires: Option<u32>,
    ) -> anyhow::Result<AlarmGrant> {
        if input.session() != self.sid {
            anyhow::bail!("that input is for another session");
        }
        let (entry, grant) = self
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_alarm(input, every, recurring, max_fires)?;
        tracing::debug!(session = %self.sid, seq = entry.seq, "alarm set");
        Ok(grant)
    }

    /// Writes an alarm's firing into the agent's terminal, whole, and records it.
    pub(crate) async fn write_alarm(&self, input: AlarmInput, how: Written) -> anyhow::Result<()> {
        if input.session() != self.sid {
            anyhow::bail!("that alarm is for another session");
        }
        if !self.running() {
            anyhow::bail!("The session isn't running");
        }
        let Written::Message(bytes) = how else {
            anyhow::bail!("an alarm is written as a message");
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = oneshot::channel();
        self.writer
            .send((Job::Message(bytes), cancelled.clone(), tx))
            .map_err(|_| anyhow::anyhow!("The session isn't running"))?;
        let written = match tokio::time::timeout(WRITE_TIMEOUT, rx).await {
            Ok(res) => res.map_err(|_| anyhow::anyhow!("The session isn't running"))??,
            Err(_) => {
                cancelled.store(true, Ordering::Release);
                anyhow::bail!("The agent isn't reading its terminal right now");
            }
        };
        let entry = self
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_alarm(&input, &written)?;
        tracing::debug!(session = %self.sid, seq = entry.seq, of = input.of(), len = entry.len, "alarm written");
        Ok(())
    }

    /// Writes a connected peer session's message into the agent's terminal, whole, and records it.
    pub(crate) async fn write_peer(&self, input: PeerInput, how: Written) -> anyhow::Result<()> {
        if input.session() != self.sid {
            anyhow::bail!("that peer message is for another session");
        }
        if !self.running() {
            anyhow::bail!("The session isn't running");
        }
        let Written::Message(bytes) = how else {
            anyhow::bail!("a peer message is written as a message");
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let (tx, rx) = oneshot::channel();
        self.writer
            .send((Job::Message(bytes), cancelled.clone(), tx))
            .map_err(|_| anyhow::anyhow!("The session isn't running"))?;
        let written = match tokio::time::timeout(WRITE_TIMEOUT, rx).await {
            Ok(res) => res.map_err(|_| anyhow::anyhow!("The session isn't running"))??,
            Err(_) => {
                cancelled.store(true, Ordering::Release);
                anyhow::bail!("The agent isn't reading its terminal right now");
            }
        };
        let entry = self
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_peer(&input, &written)?;
        tracing::debug!(session = %self.sid, seq = entry.seq, from = input.from(), msg = input.message_id(), len = entry.len, "peer message written");
        Ok(())
    }

    pub fn ledger_tail(&self, limit: usize) -> Vec<jardin_provenance::LedgerEntry> {
        self.ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tail(limit)
            .unwrap_or_default()
    }
}

/// What the session writes for an input.
pub(crate) enum Written {
    AsIs,
    Message(Vec<u8>),
    Keys(Vec<Vec<u8>>),
}

/// Keys as the terminal sends them for the arrow keys, in its current cursor mode.
pub fn arrow(up: bool, app_cursor: bool) -> Vec<u8> {
    let mut k = if app_cursor {
        b"\x1bO".to_vec()
    } else {
        b"\x1b[".to_vec()
    };
    k.push(if up { b'A' } else { b'B' });
    k
}

/// The classes a terminal frame can be (a message and a choice come in their own frames).
pub fn is_terminal_class(c: InputClass) -> bool {
    matches!(c, InputClass::Keys | InputClass::Paste | InputClass::Reply)
}
