//! Starting Chromium (and, for "Virtual display", a private Xvfb).
//!
//! - Chromium is found in `$JARDIN_CHROMIUM`, a Playwright browsers folder
//!   (`$JARDIN_BROWSERS`, `$PLAYWRIGHT_BROWSERS_PATH`), or on PATH.
//! - It is driven over a pipe ([`super::cdp`]), never a debugging port.
//! - It gets a minimal environment: PATH, a HOME of its own, LANG, and the private display if
//!   there is one; not the server's environment (its secrets, its proxy settings, the
//!   desktop's `DISPLAY` or `WAYLAND_DISPLAY`). It can never open a window on your screen.
//! - Its profile is a fresh folder per launch, deleted when it stops.
//! - The virtual display requires a cookie (`-auth`), so other programs on this computer can't
//!   watch or type into it.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use command_fds::{CommandFdExt, FdMapping};
use serde_json::Value;
use tokio::io::AsyncBufReadExt;
use tokio::sync::mpsc;

use super::cdp::{Cdp, Event};

/// Finds the Chromium to run.
pub fn find() -> Option<PathBuf> {
    if let Some(p) = crate::env::path("CHROMIUM").filter(|p| p.is_file()) {
        return Some(p);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    dirs.extend(crate::env::path("BROWSERS"));
    dirs.extend(
        std::env::var_os("PLAYWRIGHT_BROWSERS_PATH")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
    );
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".cache/ms-playwright"));
    }
    for dir in dirs {
        if let Some(p) = in_browsers_folder(&dir) {
            return Some(p);
        }
    }
    [
        "chromium",
        "chromium-browser",
        "google-chrome-stable",
        "google-chrome",
    ]
    .iter()
    .find_map(|n| which::which(n).ok())
}

/// The newest `chromium-<revision>/chrome-linux*/chrome` in a Playwright browsers folder.
fn in_browsers_folder(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let rev: u64 = name.strip_prefix("chromium-")?.parse().ok()?;
            ["chrome-linux64", "chrome-linux"]
                .iter()
                .map(|d| e.path().join(d).join("chrome"))
                .find(|p| p.is_file())
                .map(|p| (rev, p))
        })
        .collect();
    found.sort();
    found.pop().map(|(_, p)| p)
}

/// How to start it.
pub struct LaunchOptions<'a> {
    pub exe: &'a Path,
    pub headless: bool,
    pub sandbox: bool,
    pub window: (u32, u32),
    /// `(":99", xauthority file)` for the virtual display.
    pub display: Option<(&'a str, &'a Path)>,
    /// `--proxy-server`, and whether loopback must go through it too (the guard).
    pub proxy: Option<(String, bool)>,
    pub profile: &'a Path,
    pub home: &'a Path,
}

/// A running Chromium. Killed when dropped.
pub struct Chromium {
    child: tokio::process::Child,
    pub cdp: Arc<Cdp>,
    /// The browser's version, e.g. `HeadlessChrome/158.0.8127.88`.
    pub product: String,
}

impl Drop for Chromium {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl Chromium {
    pub fn alive(&mut self) -> bool {
        !self.cdp.is_closed() && matches!(self.child.try_wait(), Ok(None))
    }

    /// Asks it to close, then makes sure.
    pub async fn close(mut self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            self.cdp.call(None, "Browser.close", Value::Null),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        let _ = self.child.start_kill();
    }
}

fn args(o: &LaunchOptions<'_>) -> Vec<String> {
    let mut a: Vec<String> = [
        "--remote-debugging-pipe",
        "--no-first-run",
        "--no-default-browser-check",
        "--no-startup-window",
        "--disable-field-trial-config",
        "--disable-background-networking",
        "--disable-background-timer-throttling",
        "--disable-backgrounding-occluded-windows",
        "--disable-back-forward-cache",
        "--disable-breakpad",
        "--disable-client-side-phishing-detection",
        "--disable-component-extensions-with-background-pages",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-dev-shm-usage",
        "--disable-extensions",
        "--disable-features=Translate,MediaRouter,DialMediaRouteProvider,OptimizationHints,LensOverlay,AcceptCHFrame",
        "--disable-hang-monitor",
        "--disable-ipc-flooding-protection",
        "--disable-popup-blocking",
        "--disable-prompt-on-repost",
        "--disable-renderer-backgrounding",
        "--disable-search-engine-choice-screen",
        "--force-color-profile=srgb",
        "--metrics-recording-only",
        "--password-store=basic",
        "--use-mock-keychain",
        "--no-service-autorun",
        "--lang=en-US",
        // Don't announce automation (navigator.webdriver); many sites refuse it.
        "--disable-blink-features=AutomationControlled",
        // Nothing over UDP: no QUIC, and WebRTC only through the proxy.
        "--disable-quic",
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    a.push(format!("--user-data-dir={}", o.profile.display()));
    a.push(format!("--window-size={},{}", o.window.0, o.window.1));
    if o.headless {
        a.extend(["--headless", "--hide-scrollbars", "--mute-audio"].map(String::from));
    }
    if !o.sandbox {
        a.push("--no-sandbox".into());
    }
    if let Some((server, guard)) = &o.proxy {
        a.push(format!("--proxy-server={server}"));
        if *guard {
            // Without this Chromium sends loopback addresses around the proxy.
            a.push("--proxy-bypass-list=<-loopback>".into());
        }
    }
    a
}

fn pipe() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(std::io::Error::from)
}

/// Starts Chromium and waits until it answers. The error is its own first words when it
/// wouldn't start (e.g. "Running as root without --no-sandbox is not supported").
pub async fn launch(
    o: &LaunchOptions<'_>,
) -> Result<(Chromium, mpsc::UnboundedReceiver<Event>), String> {
    let (to_read, to_write) = pipe().map_err(|e| e.to_string())?;
    let (from_read, from_write) = pipe().map_err(|e| e.to_string())?;
    let mut cmd = tokio::process::Command::new(o.exe);
    cmd.args(args(o));
    cmd.env_clear();
    cmd.env(
        "PATH",
        std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
    );
    cmd.env("HOME", o.home);
    cmd.env(
        "LANG",
        std::env::var_os("LANG")
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| "C.UTF-8".into()),
    );
    if let Some((display, xauth)) = o.display {
        cmd.env("DISPLAY", display).env("XAUTHORITY", xauth);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.fd_mappings(vec![
        FdMapping {
            parent_fd: to_read,
            child_fd: 3,
        },
        FdMapping {
            parent_fd: from_write,
            child_fd: 4,
        },
    ])
    .map_err(|e| e.to_string())?;
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("couldn't start {}: {e}", o.exe.display()))?;
    // The child's ends of the pipes must close here, or we'd never see it go away.
    drop(cmd);
    let tail = Arc::new(Mutex::new(Vec::<String>::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(target: "jardin_tools::chromium", "{line}");
                let mut t = tail.lock().unwrap_or_else(|p| p.into_inner());
                if t.len() < 50 {
                    t.push(line);
                }
            }
        });
    }
    let tx = tokio::net::unix::pipe::Sender::from_owned_fd(to_write).map_err(|e| e.to_string())?;
    let rx =
        tokio::net::unix::pipe::Receiver::from_owned_fd(from_read).map_err(|e| e.to_string())?;
    let (cdp, events) = Cdp::start(tx, rx);
    let version = tokio::time::timeout(
        Duration::from_secs(30),
        cdp.call(None, "Browser.getVersion", Value::Null),
    )
    .await;
    match version {
        Ok(Ok(v)) => {
            let product = v
                .get("product")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Ok((
                Chromium {
                    child,
                    cdp,
                    product,
                },
                events,
            ))
        }
        other => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            // Give the stderr reader a moment to catch the last words.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let said = tail.lock().unwrap_or_else(|p| p.into_inner()).clone();
            // Chromium's log lines start with "[pid:tid:time:LEVEL:file.cc:line] ".
            let words = |l: &str| match l.trim().strip_prefix('[').and_then(|r| r.split_once("] "))
            {
                Some((_, rest)) => rest.trim().to_string(),
                None => l.trim().to_string(),
            };
            let errors = said
                .iter()
                .filter(|l| l.contains(":ERROR:") || l.contains(":FATAL:") || !l.starts_with('['));
            let first = errors.map(|l| words(l)).find(|l| !l.is_empty());
            Err(first.unwrap_or_else(|| match other {
                Err(_) => "it didn't answer within 30 s".into(),
                Ok(Err(e)) => e.to_string(),
                Ok(Ok(_)) => unreachable!(),
            }))
        }
    }
}

/// A private X display. Stopped (SIGTERM, so it removes its socket) when dropped.
pub struct Xvfb {
    child: tokio::process::Child,
    pub display: String,
    pub xauthority: PathBuf,
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        if let Some(pid) = self
            .child
            .id()
            .and_then(|p| rustix::process::Pid::from_raw(p as i32))
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
    }
}

/// An Xauthority file with one MIT-MAGIC-COOKIE-1 for display `number`, any host.
fn xauthority(number: u32, cookie: &[u8]) -> Vec<u8> {
    let num = number.to_string();
    let mut out = 0xffffu16.to_be_bytes().to_vec(); // FamilyWild: any address
    for field in [&b""[..], num.as_bytes(), b"MIT-MAGIC-COOKIE-1", cookie] {
        out.extend_from_slice(&(field.len() as u16).to_be_bytes());
        out.extend_from_slice(field);
    }
    out
}

pub async fn start_xvfb(width: u32, height: u32, dir: &Path) -> Result<Xvfb, String> {
    let xvfb = which::which("Xvfb").map_err(|_| {
        "Xvfb isn't installed; use Display: Headless, or run the server from the Nix package"
            .to_string()
    })?;
    let mut cookie = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut cookie);
    for n in 99..160u32 {
        if Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
            || Path::new(&format!("/tmp/.X{n}-lock")).exists()
        {
            continue;
        }
        let auth = dir.join(format!("Xauthority-{n}"));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&auth)
            .and_then(|mut f| f.write_all(&xauthority(n, &cookie)));
        written.map_err(|e| format!("couldn't write {}: {e}", auth.display()))?;
        let mut cmd = tokio::process::Command::new(&xvfb);
        cmd.arg(format!(":{n}"))
            .args(["-screen", "0", &format!("{width}x{height}x24")]);
        cmd.args(["-nolisten", "tcp", "-noreset", "-auth"])
            .arg(&auth);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default());
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let Ok(child) = cmd.spawn() else { continue };
        let mut x = Xvfb {
            child,
            display: format!(":{n}"),
            xauthority: auth,
        };
        for _ in 0..50 {
            if Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() {
                return Ok(x);
            }
            if !matches!(x.child.try_wait(), Ok(None)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        drop(x);
    }
    Err("couldn't start a virtual display (Xvfb)".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xauthority_format() {
        let a = xauthority(99, &[7u8; 16]);
        assert_eq!(&a[..2], &[0xff, 0xff]);
        assert_eq!(&a[2..4], &[0, 0]);
        assert_eq!(&a[4..8], b"\0\x0299");
        assert_eq!(a.len(), 2 + 2 + 4 + 2 + 18 + 2 + 16);
    }

    #[test]
    fn launch_arguments() {
        let o = LaunchOptions {
            exe: Path::new("/x/chrome"),
            headless: true,
            sandbox: false,
            window: (1280, 800),
            display: None,
            proxy: Some(("http://127.0.0.1:5555".into(), true)),
            profile: Path::new("/p"),
            home: Path::new("/h"),
        };
        let a = args(&o);
        for want in [
            "--remote-debugging-pipe",
            "--headless",
            "--no-sandbox",
            "--disable-quic",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--proxy-server=http://127.0.0.1:5555",
            "--proxy-bypass-list=<-loopback>",
            "--disable-blink-features=AutomationControlled",
            "--user-data-dir=/p",
        ] {
            assert!(a.iter().any(|x| x == want), "{want}");
        }
        assert!(!a.iter().any(|x| x.starts_with("--remote-debugging-port")));
    }
}
