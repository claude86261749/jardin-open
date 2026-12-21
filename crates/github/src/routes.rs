//! `/api/github*`: the OAuth App's settings, connecting (the OAuth App sign-in, our own), and
//! disconnecting. Like every `/api` route, only for a signed-in browser (or a script with the
//! server's key); the one exception is the callback GitHub redirects the browser to
//! (`/api/github/callback`), which is checked by its one-use `state`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use jardin_core::{ApiError, ApiResult};
use serde_json::{Value, json};

use crate::github::Github;

type S = State<Arc<Github>>;

pub fn routes(github: Arc<Github>) -> Router {
    Router::new()
        .route("/api/github", get(overview).delete(disconnect))
        .route("/api/github/client", put(set_client))
        .route("/api/github/connect", post(connect))
        .route("/api/github/callback", get(callback))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .with_state(github)
}

fn parse(raw: &Bytes) -> ApiResult<Value> {
    if raw.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(raw)
        .map_err(|e| ApiError::bad_request(format!("The request isn't JSON: {e}")))
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

async fn overview(State(g): S) -> ApiResult<axum::Json<Value>> {
    Ok(axum::Json(g.overview()))
}

async fn set_client(State(g): S, raw: Bytes) -> ApiResult<axum::Json<Value>> {
    let v = parse(&raw)?;
    Ok(axum::Json(g.set_client(text(&v, "client_id"), text(&v, "client_secret"))?))
}

async fn connect(State(g): S, raw: Bytes) -> ApiResult<axum::Json<Value>> {
    let v = parse(&raw)?;
    Ok(axum::Json(g.connect_url(text(&v, "redirect_uri"))?))
}

async fn disconnect(State(g): S) -> ApiResult<axum::Json<Value>> {
    Ok(axum::Json(g.disconnect()?))
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn page(ok: bool, msg: &str) -> Response {
    let title = if ok {
        "GitHub connected"
    } else {
        "GitHub sign-in failed"
    };
    let script = if ok {
        r#"<script>try{if(window.opener)window.opener.postMessage({type:"jardin-github",ok:true},location.origin);}catch(e){}setTimeout(function(){window.close();},600);</script>"#
    } else {
        r#"<script>try{if(window.opener)window.opener.postMessage({type:"jardin-github",ok:false},location.origin);}catch(e){}</script>"#
    };
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>{title}</title>\
         <style>body{{font:15px system-ui,sans-serif;margin:2.5em;line-height:1.5}}a{{color:#0969da}}</style>\
         <h2>{title}</h2><p>{}</p>{script}<p><a href=\"../../\">Back to Jardin</a></p>",
        escape(msg)
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            // Its own policy, so a reverse proxy doesn't sandbox the page into an opaque origin
            // (where window.opener is gone and the parent window is never told it finished).
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'"
                    .to_string(),
            ),
        ],
        html,
    )
        .into_response()
}

async fn callback(State(g): S, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Some(err) = q.get("error").filter(|s| !s.is_empty()) {
        let what = q
            .get("error_description")
            .filter(|s| !s.is_empty())
            .unwrap_or(err);
        return page(false, &format!("GitHub refused the sign-in: {what}"));
    }
    let code = q.get("code").map(String::as_str).unwrap_or("");
    let state = q.get("state").map(String::as_str).unwrap_or("");
    match g.callback(code, state).await {
        Ok(o) => {
            let login = o.get("login").and_then(Value::as_str).unwrap_or("");
            page(
                true,
                &format!("Jardin is connected to GitHub as {login}. You can close this window."),
            )
        }
        Err(e) => page(false, &e.detail),
    }
}
