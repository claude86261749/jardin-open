//! The guard as a proxy: a code session's only way out of its sandbox, one per session, run in
//! the server as tokio tasks.
//!
//! The sandbox has no network. The guard listens on a Unix socket (mode 0600) that is
//! bind-mounted into it; inside, `socat` turns 127.0.0.1:3128 into that socket and agy gets
//! `HTTPS_PROXY` and trusts only the guard's CA ([`GuardHandle::ca_cert_path`]). There is no
//! TCP listener: the old setup relayed the socket to mitmproxy on 127.0.0.1, which any local
//! process could use as an open proxy.
//!
//! It speaks HTTP/1.1 as a proxy: `CONNECT host:port` (TLS is ended with a certificate for that
//! host, signed by the guard's CA, then the requests inside are read) and absolute-form requests
//! (`GET http://host/path`). Every request is decided by the session's [`GuardState`] on its
//! real destination, the CONNECT authority or the URI's host, and then either forwarded
//! unchanged or answered by the guard itself (503, or 502 when the destination can't be
//! reached). Inside a tunnel, the TLS name (SNI) and the Host header must be that destination,
//! or the request is refused. Forwarded requests never reach this computer or the local network
//! (see `dest`).
//!
//! Bodies stream through; only setUserSettings requests and fetchUserInfo answers are read
//! (up to [`BODY_CAP`]). When an answer is a violation (telemetry on, or unreadable), it is
//! logged and saved, every open connection is cut, and everything is refused from then on; the
//! server sees it in [`GuardHandle::summary`] and stops the session.
//!
//! What it did is in the session's guard folder, in the old guard's formats (`guard.jsonl`,
//! `guard-state.json`).

mod body;
mod ca;
mod conn;
mod dest;
mod journal;
mod upstream;

use std::io;
use std::net::SocketAddr;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use rustls_pki_types::CertificateDer;
use tokio::net::UnixListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub use body::BODY_CAP;
pub use ca::{CERT_FILE as CA_CERT_FILE, KEY_FILE as CA_KEY_FILE};
pub use journal::{LOG_FILE, STATE_FILE};

use crate::policy::{self, GuardState, Policy, Summary};
use conn::Shared;
use journal::{Event, Journal};

/// How a session's guard runs.
#[derive(Debug, Clone)]
pub struct GuardConfig {
    /// The session's guard folder: guard.jsonl and guard-state.json.
    pub dir: PathBuf,
    /// The Unix socket to listen on (mode 0600; a stale one is removed first).
    pub socket: PathBuf,
    /// The CA's folder (0700), shared by all sessions: ca-cert.pem (0644), ca-key.pem (0600),
    /// made once and reused.
    pub ca_dir: PathBuf,
    /// The session may reach Colab.
    pub colab: bool,
    /// The session may reach Google Drive's API.
    pub drive: bool,
    /// The sign-in terminal, where telemetry on is switched off rather than a stop.
    pub signin: bool,
    /// The rules, by agy build ([`policy::for_sha256`]); `None` is the newest policy file.
    pub policy: Option<&'static Policy>,
    /// TESTS ONLY. Names resolved to these addresses and let through although they are local,
    /// so tests can reach their own servers on 127.0.0.1. Never set it otherwise: without it,
    /// this computer and the local network are out of reach, which is what keeps the agent
    /// off the server's own API.
    pub testing_allow_local: Vec<(String, SocketAddr)>,
    /// TESTS ONLY. One more CA trusted for upstream TLS, for those test servers.
    pub testing_upstream_root: Option<CertificateDer<'static>>,
}

impl GuardConfig {
    pub fn new(
        dir: impl Into<PathBuf>,
        socket: impl Into<PathBuf>,
        ca_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            dir: dir.into(),
            socket: socket.into(),
            ca_dir: ca_dir.into(),
            colab: false,
            drive: false,
            signin: false,
            policy: None,
            testing_allow_local: Vec::new(),
            testing_upstream_root: None,
        }
    }
}

/// The TLS crypto: ring, as the workspace builds rustls. (rustls marks it deprecated for
/// lacking post-quantum key exchange, which only its aws-lc-rs provider has.)
#[allow(deprecated)]
fn crypto() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Starts guards.
pub struct Guard;

impl Guard {
    /// Starts a session's guard: makes or reads the CA, writes guard-state.json, logs `start`
    /// and listens on the socket.
    pub async fn start(cfg: GuardConfig) -> anyhow::Result<GuardHandle> {
        let policy = match cfg.policy {
            Some(p) => p,
            None => policy::policies()?.last().context("no policy files")?,
        };
        std::fs::create_dir_all(&cfg.dir).with_context(|| format!("{}", cfg.dir.display()))?;
        let provider = crypto();
        let ca = {
            let (dir, provider) = (cfg.ca_dir.clone(), provider.clone());
            tokio::task::spawn_blocking(move || ca::Ca::load_or_create(&dir, provider))
                .await?
                .context("the guard's CA")?
        };
        let upstream = upstream::Upstream::new(provider, cfg.testing_upstream_root.as_ref())?;
        let journal = Journal::open(&cfg.dir).with_context(|| format!("{}", cfg.dir.display()))?;
        let state = GuardState::with_policy(policy, cfg.colab, cfg.signin).with_drive(cfg.drive);
        let (summary_tx, summary_rx) = watch::channel(state.summary());
        journal.save(state.summary());
        journal.log(&Event::Start);
        journal.sync().await;
        let (listener, socket_ino) = bind(&cfg.socket)
            .with_context(|| format!("the guard's socket {}", cfg.socket.display()))?;
        let root = CancellationToken::new();
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            summary: summary_tx,
            journal,
            ca,
            upstream,
            testing_allow_local: cfg.testing_allow_local,
            generation: Mutex::new(root.child_token()),
            root,
        });
        let accept = tokio::spawn(accept_loop(shared.clone(), listener));
        Ok(GuardHandle {
            shared,
            summary: summary_rx,
            accept: Some(accept),
            socket: cfg.socket,
            socket_ino,
        })
    }
}

/// A running guard. Dropping it stops it too, without waiting for its files to be written.
pub struct GuardHandle {
    shared: Arc<Shared>,
    summary: watch::Receiver<Summary>,
    accept: Option<JoinHandle<()>>,
    socket: PathBuf,
    socket_ino: u64,
}

impl GuardHandle {
    /// What the guard knows, updated after every decision and every telemetry check.
    pub fn summary(&self) -> watch::Receiver<Summary> {
        self.summary.clone()
    }

    /// The CA certificate the sandbox must trust (and only it).
    pub fn ca_cert_path(&self) -> PathBuf {
        self.shared.ca.cert_path().to_path_buf()
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    /// Stops listening, cuts every connection, removes the socket and writes what's left.
    pub async fn stop(mut self) {
        self.shared.root.cancel();
        if let Some(t) = self.accept.take() {
            let _ = t.await;
        }
        remove_socket(&self.socket, self.socket_ino);
        self.shared.journal.close().await;
    }
}

impl Drop for GuardHandle {
    fn drop(&mut self) {
        if self.accept.is_some() {
            self.shared.root.cancel();
            remove_socket(&self.socket, self.socket_ino);
        }
    }
}

async fn accept_loop(shared: Arc<Shared>, listener: UnixListener) {
    loop {
        let r = tokio::select! {
            r = listener.accept() => r,
            () = shared.root.cancelled() => break,
        };
        match r {
            Ok((stream, _)) => {
                tokio::spawn(conn::serve_client(shared.clone(), stream));
            }
            Err(e) => {
                // Out of file descriptors and the like: wait rather than spin.
                tracing::warn!(error = %e, "guard: accept");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Listens on `path`, mode 0600 from the start: the socket is made under another name, its
/// mode set, then moved into place, so nobody can connect to it before. A stale socket there is
/// replaced; one a guard still listens on, or anything else, is an error.
fn bind(path: &Path) -> anyhow::Result<(UnixListener, u64)> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                bail!("another guard is listening on it");
            }
        }
        Ok(_) => bail!("it exists and isn't a socket"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let listener = match std::os::unix::net::UnixListener::bind(&tmp) {
        Ok(l) => {
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
            std::fs::rename(&tmp, path)?;
            l
        }
        // The longer name may not fit in a socket address: bind in place, then set the mode.
        Err(_) => {
            let _ = std::fs::remove_file(path);
            let l = std::os::unix::net::UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            l
        }
    };
    let ino = std::fs::symlink_metadata(path)?.ino();
    listener.set_nonblocking(true)?;
    Ok((UnixListener::from_std(listener)?, ino))
}

/// Removes the socket if it's still ours (a new guard may have taken its place).
fn remove_socket(path: &Path, ino: u64) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.ino() == ino) {
        let _ = std::fs::remove_file(path);
    }
}
