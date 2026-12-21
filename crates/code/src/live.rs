//! The live-state ping from pi's extension (`agents/pi_live.ts`): POST `/v1/live` on the
//! session's own socket. The extension has just written `state/pi-live/live.json`; the server
//! reads it and pushes the new state and steps to the chat view at once, instead of the watch
//! loop noticing on its next poll. No body, no input: only a notice.

use std::sync::Weak;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::json;

use crate::Code;

#[derive(Clone)]
struct Me {
    code: Weak<Code>,
    sid: String,
}

/// `POST /v1/live` for one session's socket.
pub(crate) fn routes(code: Weak<Code>, sid: &str) -> Router {
    Router::new().route("/v1/live", post(ping)).with_state(Me {
        code,
        sid: sid.to_string(),
    })
}

async fn ping(State(me): State<Me>) -> Response {
    let Some(code) = me.code.upgrade() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "The server is shutting down",
        );
    };
    match code.live_ping(&me.sid) {
        Ok(()) => axum::Json(json!({"ok": true})).into_response(),
        Err(e) => refuse(e.status, e.detail),
    }
}

fn refuse(status: StatusCode, detail: impl Into<String>) -> Response {
    let mut r = axum::Json(json!({"detail": detail.into()})).into_response();
    *r.status_mut() = status;
    r
}
