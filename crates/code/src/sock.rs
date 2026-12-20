//! A pi session's Jardin socket: the one way from its sandbox to this server, while it runs.
//!
//! It is the session's own (`<session>/jardin.sock`, mode 0600), mounted read-only at
//! `/run/jardin/jardin.sock` in its sandbox alone, and closes when the session stops. It
//! answers only what the session's grants allow, decided on every request:
//!
//! - Google access tokens for the services the session has on ([`jardin_google::token_routes`]);
//! - messages with the sessions you connected it to ([`crate::peers`]).
//!
//! The other end is the sandbox, so nothing it sends is trusted: a few connections at a time,
//! headers within seconds, small bodies, every connection with a deadline.

use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use axum::Router;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::UnixListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Connections served at once; more wait in the kernel's backlog.
const MAX_CONNECTIONS: usize = 8;
/// The longest one connection may last: a wait for messages (at most 5 minutes) and a margin.
const CONNECTION_DEADLINE: Duration = Duration::from_secs(330);
const HEADER_DEADLINE: Duration = Duration::from_secs(5);
/// The largest request body (a message is at most 32 KB).
pub const MAX_BODY: usize = 64 * 1024;

/// A running socket. Dropping it stops it too.
pub struct SessionSocket {
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
    path: PathBuf,
    ino: u64,
}

impl SessionSocket {
    /// Listens on `path` and serves `app` (with the body limit and a 404 for anything else).
    pub fn start(path: &Path, app: Router) -> anyhow::Result<Self> {
        let (listener, ino) =
            bind(path).with_context(|| format!("the session's socket {}", path.display()))?;
        let app = app
            .fallback(|| async {
                jardin_google::refuse(axum::http::StatusCode::NOT_FOUND, "No such thing here")
            })
            .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY));
        let cancel = CancellationToken::new();
        let task = tokio::spawn(accept_loop(listener, app, cancel.clone()));
        Ok(Self {
            cancel,
            task: Some(task),
            path: path.to_path_buf(),
            ino,
        })
    }

    /// Stops listening, cuts every connection and removes the socket.
    pub async fn stop(mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
        }
        remove_socket(&self.path, self.ino);
    }
}

impl Drop for SessionSocket {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            t.abort();
        }
        remove_socket(&self.path, self.ino);
    }
}

async fn accept_loop(listener: UnixListener, app: Router, cancel: CancellationToken) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        // A free slot first, so a flood of connections waits in the kernel's backlog instead of
        // costing this process descriptors.
        let permit = tokio::select! {
            p = slots.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
            () = cancel.cancelled() => break,
        };
        let stream = tokio::select! {
            r = listener.accept() => match r {
                Ok((s, _)) => s,
                Err(e) => {
                    tracing::warn!(error = %e, "a session's socket: accept");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = cancel.cancelled() => break,
        };
        let svc = TowerToHyperService::new(app.clone());
        let cancel = cancel.clone();
        tokio::spawn(async move {
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_DEADLINE)
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(stream), svc);
            tokio::select! {
                _ = tokio::time::timeout(CONNECTION_DEADLINE, conn) => {}
                () = cancel.cancelled() => {}
            }
            drop(permit);
        });
    }
}

/// Listens on `path`, mode 0600 from the start: the socket is made under another name, its mode
/// set, then moved into place, so nobody can connect to it before. A stale socket there is
/// replaced; one something still listens on, or anything else, is an error.
fn bind(path: &Path) -> anyhow::Result<(UnixListener, u64)> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() => {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                bail!("something is listening on it already");
            }
            std::fs::remove_file(path)?;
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
            let l = std::os::unix::net::UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            l
        }
    };
    let ino = std::fs::symlink_metadata(path)?.ino();
    listener.set_nonblocking(true)?;
    Ok((UnixListener::from_std(listener)?, ino))
}

/// Removes the socket if it's still this one.
fn remove_socket(path: &Path, ino: u64) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.ino() == ino) {
        let _ = std::fs::remove_file(path);
    }
}
