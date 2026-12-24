//! The server's own routes and the checks every request passes.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use futures::{SinkExt, StreamExt};
use jardin_core::ApiError;
use jardin_core::events::UiHub;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::{self, Keys};
use crate::term_ws::TermWs;

#[derive(Clone)]
pub struct Web {
    pub keys: Keys,
    pub ui_dir: PathBuf,
    pub ui: UiHub,
    pub bridge: jardin_bridge::Bridge,
    pub term: Arc<TermWs>,
    /// The runner's status, sent to a UI tab when it connects.
    pub status: Arc<dyn Fn() -> Value + Send + Sync>,
}

const NOT_SIGNED_IN: &str =
    "This browser isn't signed in: open the link the server printed when it started";

/// Paths anyone may load: the app's page (which shows the sign-in page to a browser that isn't
/// signed in), its static files, signing in, and the extension's socket (its own token).
fn public(path: &str) -> bool {
    path == "/"
        || path == "/login"
        || path.starts_with("/static/")
        || path == "/api/auth/login"
        || path == "/api/github/callback"
        || path == "/ws/bridge"
        || path == "/favicon.ico"
}

pub async fn guard(State(w): State<Web>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let path = req.uri().path().to_string();
    if !auth::host_ok(h) {
        return ApiError::forbidden("bad host").into_response();
    }
    // The extension's socket has a moz-extension:// origin and its own token.
    if path != "/ws/bridge" {
        if !auth::origin_ok(h) {
            return ApiError::forbidden("bad origin").into_response();
        }
        // GitHub sends the browser back here from another site (a top-level GET, with the
        // one-use state in the query; the sign-in is checked on the server).
        if (path.starts_with("/api/") || path.starts_with("/ws/"))
            && path != "/api/github/callback"
            && !auth::fetch_site_ok(h)
        {
            return ApiError::forbidden("bad origin").into_response();
        }
    }
    if !public(&path) && !w.keys.signed_in(h) {
        return ApiError::unauthorized(NOT_SIGNED_IN).into_response();
    }
    let mut res = next.run(req).await;
    let hs = res.headers_mut();
    hs.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    hs.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if path.starts_with("/static/katex/")
        || path.starts_with("/static/xterm/")
        || path.starts_with("/static/fonts/")
    {
        // Vendored libraries and fonts rarely change; avoid revalidation round-trips on slow links.
        hs.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    } else if path.starts_with("/static/") {
        // The UI's files are small: have the browser check for a newer one every time, so an
        // update never leaves an old script running against a new server.
        hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    } else {
        // The signed-in page and API responses can contain private data.
        hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if path == "/" || path == "/login" {
        // No other site may frame the app (clickjacking).
        hs.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        hs.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );
    }
    res
}

pub fn routes(w: Web) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/login", get(login_page))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/ws/ui", get(ws_ui))
        .route("/ws/term/{sid}", get(ws_term))
        .route("/ws/bridge", get(ws_bridge))
        .nest_service(
            "/static",
            tower_http::services::ServeDir::new(w.ui_dir.clone()),
        )
        .with_state(w)
}

#[derive(Deserialize)]
struct KeyQuery {
    key: Option<String>,
}

/// The app's page. With `?key=`, signs this browser in and comes back without it in the
/// address. A browser that isn't signed in gets the sign-in page.
async fn index(State(w): State<Web>, Query(q): Query<KeyQuery>, h: HeaderMap) -> Response {
    if let Some(k) = q.key {
        if w.keys.check_login(&k) {
            // Relative, like every URL of the app: behind a proxy that serves it under a path of
            // its own, the browser stays under that path.
            let mut r = Redirect::to("./").into_response();
            r.headers_mut()
                .insert(header::SET_COOKIE, w.keys.set_cookie());
            return r;
        }
        return login_html(&w, StatusCode::UNAUTHORIZED);
    }
    if !w.keys.signed_in(&h) {
        return login_html(&w, StatusCode::OK);
    }
    let Ok(page) = tokio::fs::read_to_string(w.ui_dir.join("index.html")).await else {
        return ApiError::internal(format!("The UI isn't at {}", w.ui_dir.display()))
            .into_response();
    };
    // The extension picks this up (its pair.js) to connect to /ws/bridge: only a signed-in
    // browser's page has it.
    let meta = format!(
        "<meta name=\"jardin-bridge-token\" content=\"{}\">",
        w.keys.bridge
    );
    let page = match page.find("<head>") {
        Some(i) => format!("{}{meta}{}", &page[..i + 6], &page[i + 6..]),
        None => format!("{meta}{page}"),
    };
    Html(page).into_response()
}

async fn login_page(State(w): State<Web>) -> Response {
    login_html(&w, StatusCode::OK)
}

fn login_html(w: &Web, status: StatusCode) -> Response {
    let page = std::fs::read_to_string(w.ui_dir.join("login.html")).unwrap_or_else(|_| {
        format!("<!doctype html><meta charset=utf-8><title>Sign in</title><p>{NOT_SIGNED_IN}.</p>")
    });
    (status, Html(page)).into_response()
}

#[derive(Deserialize)]
struct Login {
    key: String,
}

async fn login(State(w): State<Web>, body: Option<axum::Json<Login>>) -> Response {
    match body {
        Some(axum::Json(b)) if w.keys.check_login(b.key.trim()) => {
            let mut r = axum::Json(json!({"ok": true})).into_response();
            r.headers_mut()
                .insert(header::SET_COOKIE, w.keys.set_cookie());
            r
        }
        _ => ApiError::unauthorized("That isn't this server's key").into_response(),
    }
}

async fn logout() -> Response {
    let mut r = axum::Json(json!({"ok": true})).into_response();
    r.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("jardin=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"),
    );
    r
}

/// Pushes every change to an open UI tab.
async fn ws_ui(State(w): State<Web>, up: WebSocketUpgrade) -> Response {
    up.on_upgrade(move |socket| async move {
        let (mut sink, mut stream) = socket.split();
        let mut rx = w.ui.subscribe();
        let first = json!({"type": "status", "status": (w.status)()});
        if sink
            .send(Message::Text(first.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
        let push = tokio::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                match rx.recv().await {
                    Ok(m) => {
                        if sink
                            .send(Message::Text(m.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    // A tab that fell behind reloads its state on its own (it asks again).
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
        });
        while let Some(Ok(m)) = stream.next().await {
            if matches!(m, Message::Close(_)) {
                break;
            }
        }
        push.abort();
    })
}

#[derive(Deserialize)]
struct TermWsQuery {
    pty: Option<u8>,
}

async fn ws_term(
    State(w): State<Web>,
    Path(sid): Path<String>,
    Query(q): Query<TermWsQuery>,
    up: WebSocketUpgrade,
) -> Response {
    if !w.term.exists(&sid) {
        return ApiError::not_found("No such session").into_response();
    }
    let term = w.term.clone();
    let want_pty = q.pty != Some(0);
    up.on_upgrade(move |socket| term.serve(socket, sid, want_pty))
}

#[derive(Deserialize)]
struct BridgeQuery {
    token: Option<String>,
}

/// The extension's connection. Only with the bridge token, which a signed-in app page gives
/// the extension; anything else is closed with 4401 (the extension then waits to be paired).
async fn ws_bridge(
    State(w): State<Web>,
    Query(q): Query<BridgeQuery>,
    h: HeaderMap,
    up: WebSocketUpgrade,
) -> Response {
    let from_extension = h
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|o| o.starts_with("moz-extension://"));
    let paired = q.token.as_deref().is_some_and(|t| w.keys.check_bridge(t));
    up.on_upgrade(move |mut socket: WebSocket| async move {
        if !(from_extension && paired) {
            let reason = if from_extension {
                "not paired: open the app in this Firefox"
            } else {
                "not the extension"
            };
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code: 4401,
                    reason: reason.into(),
                })))
                .await;
            return;
        }
        w.bridge.serve(socket).await;
    })
}
