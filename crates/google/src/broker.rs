//! What a pi session's Jardin socket answers about Google: access tokens for the services the
//! session has on ([`token_routes`]). The socket itself (one per running pi session, mounted only
//! in its sandbox) is the code sessions' (jardin-code's `sock`); having it is what lets a session
//! ask, and it closes with the session.
//!
//! ```text
//! GET /v1/services        {"services": {"drive": {"access": "full"}, "colab": {}}}
//! GET /v1/token/drive     {"access_token", "token_type": "Bearer", "expires_at", "expires_in", "scope"}
//! GET /v1/token/colab     the same, for Colab; 403 for a service the session doesn't have
//! ```
//!
//! Only access tokens, never a refresh token. Each one handed out is logged to the session's
//! `google.jsonl` (outside the sandbox): when, for which service and sign-in, until when; never
//! the token.

use std::collections::HashMap;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};

use crate::google::{Google, Service};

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

/// An answer the session gets when it may not have something: never cached.
pub fn refuse(status: StatusCode, detail: impl Into<String>) -> Response {
    let mut r = (status, axum::Json(json!({"detail": detail.into()}))).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// The Google part of a session's socket: `/v1/services` and `/v1/token/{service}`, for the
/// services in `grant`, logging to `log`.
pub fn token_routes(google: Arc<Google>, grant: Grant, log: &Path) -> Router {
    let shared = Arc::new(Shared {
        google,
        grant,
        log: log.to_path_buf(),
        last: Mutex::new(HashMap::new()),
    });
    Router::new()
        .route("/v1/services", get(services))
        .route("/v1/token/{service}", get(token))
        .with_state(shared)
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
