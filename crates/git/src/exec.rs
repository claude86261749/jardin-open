//! Running a program with a time limit and capturing what it prints.
//!
//! `std::process` has no timeout of its own. A git that waits for something (a sign-in prompt
//! that never comes, a remote that doesn't answer) must not hold a request, or a code session's
//! hand-back, forever: after the limit the program is killed and the caller gets
//! [`RunError::Timeout`].
//!
//! The program runs in a process group of its own, so killing it also ends what it started
//! (`ssh`, credential helpers). Output is read by threads of its own, so a program that prints a
//! lot never blocks on a full pipe; a helper that keeps the pipes open after git ended doesn't
//! hold us either: what came until then is used.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// What a finished program left behind.
#[derive(Debug)]
pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// The exit code; None when a signal ended it.
    pub fn code(&self) -> Option<i32> {
        self.status.code()
    }
}

#[derive(Debug)]
pub(crate) enum RunError {
    /// The program couldn't be started (not found, not executable).
    Spawn(std::io::Error),
    /// It ran longer than allowed and was killed.
    Timeout,
}

/// How long to wait for the output pipes to close once the program itself has ended (a helper
/// it started may still hold them).
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Runs `cmd` with `input` on its standard input (none when empty), for at most `limit`.
pub(crate) fn run(mut cmd: Command, input: &[u8], limit: Duration) -> Result<Output, RunError> {
    cmd.stdin(if input.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .process_group(0);
    let mut child = cmd.spawn().map_err(RunError::Spawn)?;
    let deadline = Instant::now() + limit;

    if let Some(mut stdin) = child.stdin.take() {
        let data = input.to_vec();
        // A program that doesn't read its input gets a broken pipe here, which is its business.
        thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());

    let status = match wait_until(&mut child, deadline) {
        Some(status) => status,
        None => {
            kill_group(&child);
            let _ = child.wait();
            return Err(RunError::Timeout);
        }
    };
    let grace = Instant::now() + DRAIN_GRACE;
    Ok(Output {
        status,
        stdout: collect(stdout, grace),
        stderr: collect(stderr, grace),
    })
}

/// Waits for the child, polling: unlike a blocking wait in another thread, this never races
/// with the kill (the child isn't reaped until we see it end, so its pid can't be reused).
fn wait_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    let mut pause = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            // Can't happen for a child we own; treat it as ended so the caller isn't stuck.
            Err(_) => return child.wait().ok(),
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        thread::sleep(pause.min(deadline - now));
        pause = (pause * 2).min(Duration::from_millis(25));
    }
}

fn kill_group(child: &Child) {
    let pid = rustix::process::Pid::from_child(child);
    if rustix::process::kill_process_group(pid, rustix::process::Signal::KILL).is_err() {
        // The group is gone already, or never formed: kill the child itself.
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

/// A pipe being read to its end by a thread of its own.
struct Drain {
    buf: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> Drain {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let (tx, done) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        let buf = buf.clone();
        thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => buf
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = tx.send(());
        });
    }
    // Without a pipe `tx` is dropped here, so `done` reports at once.
    Drain { buf, done }
}

/// What the pipe brought, once it closed or `until` passed, whichever comes first.
fn collect(d: Drain, until: Instant) -> Vec<u8> {
    let _ = d
        .done
        .recv_timeout(until.saturating_duration_since(Instant::now()));
    std::mem::take(&mut *d.buf.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_and_status() {
        let mut c = Command::new("sh");
        c.args(["-c", "cat; echo err >&2; exit 3"]);
        let out = run(c, b"hello", Duration::from_secs(10)).unwrap();
        assert_eq!(out.code(), Some(3));
        assert_eq!(out.stdout, b"hello");
        assert_eq!(out.stderr, b"err\n");
    }

    #[test]
    fn a_program_past_its_time_is_killed_with_what_it_started() {
        let mut c = Command::new("sh");
        // The background sleep keeps the pipes open: the kill of the group must end it too.
        c.args(["-c", "sleep 30 & sleep 30"]);
        let t = Instant::now();
        assert!(matches!(
            run(c, b"", Duration::from_millis(200)),
            Err(RunError::Timeout)
        ));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_helper_holding_the_pipes_doesnt_hold_us() {
        let mut c = Command::new("sh");
        // setsid: out of our group, as a daemon would be; it keeps stdout open.
        c.args(["-c", "echo done; setsid sleep 30 & exit 0"]);
        let t = Instant::now();
        let out = run(c, b"", Duration::from_secs(20)).unwrap();
        assert!(out.success());
        assert_eq!(out.stdout, b"done\n", "what came before is kept");
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_missing_program() {
        assert!(matches!(
            run(
                Command::new("/nonexistent/program"),
                b"",
                Duration::from_secs(1)
            ),
            Err(RunError::Spawn(_))
        ));
    }
}
