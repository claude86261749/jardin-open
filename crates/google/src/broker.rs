//! A session's token socket: where a pi session with Drive or Colab on asks for access tokens.
//!
//! The socket is the session's own (`<session>/google.sock`, mode 0600), and only its sandbox
//! has it, mounted read-only at `/run/jardin/google.sock`: having it is what lets a session ask,
//! and it answers only for the services that session has on. It hands out access tokens, never
//! a refresh token, and closes with the session. What it answers (HTTP over the socket):
//!
//! ```text
//! GET /v1/services        {"services": {"drive": {"access": "full"}, "colab": {}}}
//! GET /v1/token/drive     {"access_token", "token_type": "Bearer", "expires_at", "expires_in", "scope"}
//! GET /v1/token/colab     the same, for Colab; 403 for a service the session doesn't have
//! ```
//!
//! Each token handed out is logged to `<session>/google.jsonl` (outside the sandbox): when, for
//! which service and sign-in, until when. Never the token.
//!
//! The other end is the sandbox, so nothing it sends is trusted: requests are tiny GETs, a few
//! connections at a time, each with a deadline; anything else is refused.

use std::collections::HashMap;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::google::{Google, Service};

/// Connections served at once; more wait (in the kernel's backlog) or are dropped.
const MAX_CONNECTIONS: usize = 8;
/// The longest one connection may last (a token from Google takes at most 20 s).
const CONNECTION_DEADLINE: Duration = Duration::from_secs(45);
const HEADER_DEADLINE: Duration = Duration::from_secs(5);

/// What one session may ask for.
#[derive(Debug, Clone)]
pub struct Grant {
    pub session: String,
    pub services: Vec<Service>,
}

struct Shared {
    google: Arc<Google>,
    grant: Grant,
    log: PathBuf,
    /// The last token handed out per service (its expiry), so the log has a line per token,
    /// not per request.
    last: Mutex<HashMap<Service, f64>>,
}

/// A session's running token socket. Dropping it stops it too.
pub struct Broker {
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
    socket: PathBuf,
    ino: u64,
}

impl Broker {
    /// Listens on `socket` for the session in `grant`; logs to `log`.
    pub async fn start(
        google: Arc<Google>,
        socket: &Path,
        log: &Path,
        grant: Grant,
    ) -> anyhow::Result<Broker> {
        let (listener, ino) =
            bind(socket).with_context(|| format!("the token socket {}", socket.display()))?;
        let shared = Arc::new(Shared {
            google,
            grant,
            log: log.to_path_buf(),
            last: Mutex::new(HashMap::new()),
        });
        let app = Router::new()
            .route("/v1/services", get(services))
            .route("/v1/token/{service}", get(token))
            .fallback(|| async { refuse(StatusCode::NOT_FOUND, "No such thing here") })
            .with_state(shared.clone());
        let cancel = CancellationToken::new();
        let task = tokio::spawn(accept_loop(listener, app, cancel.clone()));
        tracing::info!(
            session = %shared.grant.session,
            services = ?shared.grant.services.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            "google: the session's token socket is open"
        );
        Ok(Broker {
            cancel,
            task: Some(task),
            socket: socket.to_path_buf(),
            ino,
        })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Stops listening, cuts every connection and removes the socket.
    pub async fn stop(mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), t).await;
        }
        remove_socket(&self.socket, self.ino);
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(t) = self.task.take() {
            t.abort();
        }
        remove_socket(&self.socket, self.ino);
    }
}

async fn accept_loop(listener: UnixListener, app: Router, cancel: CancellationToken) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        // Wait for a free slot first, so a flood of connections waits in the kernel's backlog
        // instead of costing this process descriptors.
        let permit = tokio::select! {
            p = slots.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
            () = cancel.cancelled() => break,
        };
        let stream = tokio::select! {
            r = listener.accept() => match r {
                Ok((s, _)) => s,
                Err(e) => {
                    tracing::warn!(error = %e, "google: token socket accept");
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

fn refuse(status: StatusCode, detail: impl Into<String>) -> Response {
    let mut r = (status, axum::Json(json!({"detail": detail.into()}))).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn services(State(s): State<Arc<Shared>>) -> Response {
    let mut out = serde_json::Map::new();
    for svc in &s.grant.services {
        let info = match svc {
            Service::Drive => {
                json!({"access": s.google.drive_access().map(|a| a.as_str())})
            }
            Service::Colab => json!({}),
        };
        out.insert(svc.as_str().into(), info);
    }
    axum::Json(json!({"services": out})).into_response()
}

async fn token(State(s): State<Arc<Shared>>, UrlPath(name): UrlPath<String>) -> Response {
    let Some(service) = Service::parse(&name) else {
        return refuse(StatusCode::NOT_FOUND, "No such service: drive or colab");
    };
    if !s.grant.services.contains(&service) {
        return refuse(
            StatusCode::FORBIDDEN,
            format!(
                "This session doesn't have {} on: switch it on for the session in Jardin (it takes effect when the session starts again)",
                service.name()
            ),
        );
    }
    match s.google.token_for(service).await {
        Ok(t) => {
            let fresh = {
                let mut last = s.last.lock().unwrap_or_else(|e| e.into_inner());
                last.insert(service, t.expires_at) != Some(t.expires_at)
            };
            if fresh {
                log(
                    &s.log,
                    &json!({"at": jardin_core::time::now(), "service": service.as_str(), "credential": t.credential,
                            "expires_at": t.expires_at, "ok": true}),
                );
                tracing::info!(session = %s.grant.session, service = service.as_str(), "google: access token handed to the session");
            }
            let mut r = axum::Json(t.to_json()).into_response();
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(e) => {
            log(
                &s.log,
                &json!({"at": jardin_core::time::now(), "service": service.as_str(), "ok": false, "detail": e.detail}),
            );
            let status = if e.status.is_server_error() {
                e.status
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            refuse(status, e.detail)
        }
    }
}

/// One line in the session's log; a failure to write it is logged, not fatal.
fn log(path: &Path, line: &Value) {
    let r = (|| -> io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
        writeln!(f, "{line}")
    })();
    if let Err(e) = r {
        tracing::warn!(error = %e, file = %path.display(), "google: the token log");
    }
}

/// Listens on `path`, mode 0600 from the start: the socket is made under another name, its mode
/// set, then moved into place, so nobody can connect to it before. A stale socket there is
/// replaced; one something still listens on, or anything else, is an error.
fn bind(path: &Path) -> anyhow::Result<(UnixListener, u64)> {
    use std::os::unix::fs::FileTypeExt;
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
