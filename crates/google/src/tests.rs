//! The sign-ins against a stand-in for Google's token endpoint (and Drive's `about`), and a
//! session's token socket.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use jardin_core::events::UiHub;
use jardin_store::Db;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use crate::oauth::{RCLONE_CLIENT_ID, RCLONE_CLIENT_SECRET, SCOPE_COLAB, SCOPE_DRIVE};
use crate::{Broker, Endpoints, Google, Grant, Service, SigninInput, store};

/// How the stand-in answers a refresh token.
#[derive(Clone)]
enum Answer {
    Ok {
        scope: &'static str,
        expires_in: u64,
    },
    Rotate {
        scope: &'static str,
        new: &'static str,
    },
    Rejected,
}

#[derive(Default)]
struct Mock {
    answers: HashMap<String, Answer>,
    /// Every refresh: (client_id, client_secret, refresh_token).
    calls: Vec<(String, String, String)>,
    issued: u64,
}

type M = Arc<Mutex<Mock>>;

async fn token_endpoint(State(m): State<M>, body: String) -> axum::response::Response {
    let form: HashMap<String, String> = body
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| {
            (
                k.to_string(),
                percent_encoding::percent_decode_str(v)
                    .decode_utf8_lossy()
                    .into_owned(),
            )
        })
        .collect();
    let mut m = m.lock().unwrap();
    let get = |k: &str| form.get(k).cloned().unwrap_or_default();
    assert_eq!(get("grant_type"), "refresh_token");
    m.calls
        .push((get("client_id"), get("client_secret"), get("refresh_token")));
    m.issued += 1;
    let n = m.issued;
    match m.answers.get(&get("refresh_token")).cloned() {
        Some(Answer::Ok { scope, expires_in }) => axum::Json(json!({
            "access_token": format!("ya29.mock-{n}"), "expires_in": expires_in, "scope": scope, "token_type": "Bearer"
        }))
        .into_response(),
        Some(Answer::Rotate { scope, new }) => axum::Json(json!({
            "access_token": format!("ya29.mock-{n}"), "expires_in": 3599, "scope": scope, "token_type": "Bearer",
            "refresh_token": new
        }))
        .into_response(),
        Some(Answer::Rejected) | None => (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."})),
        )
            .into_response(),
    }
}

async fn about(h: HeaderMap) -> axum::response::Response {
    let auth = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !auth.starts_with("Bearer ya29.mock-") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    axum::Json(json!({"user": {"emailAddress": "you@example.com"}})).into_response()
}

async fn google_with(answers: &[(&str, Answer)]) -> (Arc<Google>, M, UiHub) {
    let mock: M = Arc::new(Mutex::new(Mock::default()));
    for (k, a) in answers {
        mock.lock()
            .unwrap()
            .answers
            .insert(k.to_string(), a.clone());
    }
    let app = Router::new()
        .route("/token", post(token_endpoint))
        .route("/about", get(about))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ui = UiHub::new();
    let g = Google::with_endpoints(
        Db::memory().unwrap(),
        ui.clone(),
        Endpoints {
            token: format!("http://{addr}/token"),
            drive_about: format!("http://{addr}/about"),
        },
    )
    .unwrap();
    (g, mock, ui)
}

fn input(token: &str) -> SigninInput {
    SigninInput {
        token: Some(token.into()),
        ..Default::default()
    }
}

const DRIVE_OK: Answer = Answer::Ok {
    scope: SCOPE_DRIVE,
    expires_in: 3599,
};

#[tokio::test]
async fn connects_an_rclone_token_and_never_shows_it() {
    let (g, mock, ui) = google_with(&[("1//0gDriveRefresh", DRIVE_OK)]).await;
    let mut events = ui.subscribe();
    let c = g
        .add(input(r#"{"access_token":"ya29.old","token_type":"Bearer","refresh_token":"1//0gDriveRefresh","expiry":"2026-12-20T21:00:00Z"}"#))
        .await
        .unwrap();
    // rclone's own client, as rclone uses when the remote names none.
    let calls = mock.lock().unwrap().calls.clone();
    assert_eq!(
        calls,
        vec![(
            RCLONE_CLIENT_ID.to_string(),
            RCLONE_CLIENT_SECRET.to_string(),
            "1//0gDriveRefresh".to_string()
        )]
    );
    assert_eq!(c["services"], json!(["drive"]));
    assert_eq!(c["drive_access"], "full");
    assert_eq!(c["client"], "rclone");
    assert_eq!(c["email"], "you@example.com");
    assert_eq!(c["label"], "you@example.com");
    assert_eq!(c["status"], "ok");
    // What the API and the UI's events carry: never the refresh token, the client secret, or an
    // access token.
    let overview = g.overview().unwrap().to_string();
    let event = events.try_recv().unwrap().to_string();
    for text in [c.to_string(), overview.clone(), event] {
        for secret in ["1//0gDriveRefresh", RCLONE_CLIENT_SECRET, "ya29."] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }
    // The first sign-in for Drive is the one Drive uses; new sessions don't get it unless asked.
    let o: Value = serde_json::from_str(&overview).unwrap();
    assert_eq!(o["use"]["drive"], c["id"]);
    assert_eq!(o["use"]["colab"], Value::Null);
    assert_eq!(o["services"]["drive"]["ready"], true);
    assert_eq!(g.session_defaults(), (false, false));
}

#[tokio::test]
async fn access_tokens_are_reused_until_near_expiry() {
    let (g, mock, _) = google_with(&[
        ("1//0gA", DRIVE_OK),
        (
            "1//0gShort",
            Answer::Ok {
                scope: SCOPE_DRIVE,
                expires_in: 200,
            },
        ),
    ])
    .await;
    let a = g.add(input("1//0gA")).await.unwrap();
    let id = a["id"].as_str().unwrap();
    let t1 = g.access_token(id).await.unwrap();
    let t2 = g.token_for(Service::Drive).await.unwrap();
    assert_eq!(t1.token.expose(), "ya29.mock-1");
    assert_eq!(t2.token.expose(), "ya29.mock-1");
    assert_eq!(mock.lock().unwrap().calls.len(), 1);
    assert!(t1.expires_at > jardin_core::time::now() + 3000.0);
    let j = t1.to_json();
    assert_eq!(j["token_type"], "Bearer");
    assert_eq!(j["scope"], SCOPE_DRIVE);

    // A token with less than five minutes left isn't handed out: a new one is made.
    let b = g.add(input("1//0gShort")).await.unwrap();
    let id = b["id"].as_str().unwrap();
    let n = mock.lock().unwrap().calls.len();
    g.access_token(id).await.unwrap();
    g.access_token(id).await.unwrap();
    assert_eq!(mock.lock().unwrap().calls.len(), n + 2);
}

#[tokio::test]
async fn a_rejected_signin_waits_for_a_new_token() {
    let (g, mock, _) = google_with(&[("1//0gWas", DRIVE_OK), ("1//0gNew", DRIVE_OK)]).await;
    let c = g.add(input("1//0gWas")).await.unwrap();
    let id = c["id"].as_str().unwrap().to_string();
    mock.lock()
        .unwrap()
        .answers
        .insert("1//0gWas".into(), Answer::Rejected);
    // Revoked at Google: checking says so, and it's marked for reconnecting.
    let e = g.check(&id).await.unwrap_err();
    assert!(e.detail.contains("connect it again"), "{}", e.detail);
    let c = store::get(&g.db_for_tests(), &id).unwrap();
    assert_eq!(c.status, "reconnect");
    // Asking for a token doesn't ask Google again.
    let n = mock.lock().unwrap().calls.len();
    assert!(g.token_for(Service::Drive).await.is_err());
    assert_eq!(mock.lock().unwrap().calls.len(), n);
    // A new token fixes it, keeping its name and its place.
    let fixed = g
        .update(
            &id,
            SigninInput {
                token: Some("1//0gNew".into()),
                label: Some("Work Drive".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(fixed["status"], "ok");
    assert_eq!(fixed["label"], "Work Drive");
    assert_eq!(fixed["id"], json!(id));
    assert_eq!(g.token_for(Service::Drive).await.unwrap().credential, id);
}

#[tokio::test]
async fn a_rotated_refresh_token_replaces_the_old_one() {
    let (g, _, _) = google_with(&[(
        "1//0gOld",
        Answer::Rotate {
            scope: SCOPE_COLAB,
            new: "1//0gRotated",
        },
    )])
    .await;
    let c = g
        .add(input(r#"{"type":"authorized_user","client_id":"9-x.apps.googleusercontent.com","client_secret":"GOCSPX-own","refresh_token":"1//0gOld"}"#))
        .await
        .unwrap();
    assert_eq!(c["client"], "own");
    assert_eq!(c["services"], json!(["colab"]));
    assert_eq!(c["email"], Value::Null);
    let stored = store::get(&g.db_for_tests(), c["id"].as_str().unwrap()).unwrap();
    assert_eq!(stored.refresh_token.expose(), "1//0gRotated");
    assert_eq!(stored.client_secret.expose(), "GOCSPX-own");
    assert_eq!(g.uses().colab.as_deref(), c["id"].as_str());
}

#[tokio::test]
async fn refused_signins_are_not_kept() {
    let (g, _, _) = google_with(&[(
        "1//0gMail",
        Answer::Ok {
            scope: "https://www.googleapis.com/auth/gmail.readonly",
            expires_in: 3599,
        },
    )])
    .await;
    let e = g.add(input("1//0gUnknown")).await.unwrap_err();
    assert!(e.detail.contains("no longer accepts"), "{}", e.detail);
    let e = g.add(input("1//0gMail")).await.unwrap_err();
    assert!(e.detail.contains("neither Drive nor Colab"), "{}", e.detail);
    let e = g
        .add(SigninInput {
            token: Some("1//0gX".into()),
            client_id: Some("own.apps.googleusercontent.com".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(e.detail.contains("client secret"), "{}", e.detail);
    assert_eq!(g.overview().unwrap()["credentials"], json!([]));
}

#[tokio::test]
async fn services_use_only_fitting_signins() {
    let (g, _, _) = google_with(&[("1//0gD", DRIVE_OK)]).await;
    let c = g.add(input("1//0gD")).await.unwrap();
    let id = c["id"].as_str().unwrap();
    assert!(g.set_use(&json!({"colab": id})).is_err());
    assert!(g.token_for(Service::Colab).await.is_err());
    let o = g
        .set_use(&json!({"drive": id, "pi_drive": true, "pi_colab": true}))
        .unwrap();
    assert_eq!(o["use"]["pi_drive"], true);
    // Colab is on for new sessions only once it has a sign-in.
    assert_eq!(g.session_defaults(), (true, false));
    g.remove(id).await.unwrap();
    assert_eq!(g.uses().drive, None);
    assert!(!g.available(Service::Drive));
    assert_eq!(g.session_defaults(), (false, false));
}

/// Against Google itself (network): TLS to its token endpoint works, the request is as Google
/// expects it (rclone's client is accepted), and a refresh token it doesn't know is rejected.
/// `cargo test -p jardin-google -- --ignored`.
#[tokio::test]
#[ignore]
async fn google_rejects_an_unknown_refresh_token() {
    let g = Google::new(Db::memory().unwrap(), UiHub::new()).unwrap();
    let e = g.add(input("1//0gNotARealToken")).await.unwrap_err();
    assert!(e.detail.contains("invalid_grant"), "{}", e.detail);
}

async fn get_unix(sock: &Path, path: &str) -> (u16, Value) {
    let mut s = tokio::net::UnixStream::connect(sock).await.unwrap();
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: jardin\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8(buf).unwrap();
    let status: u16 = text[9..12].parse().unwrap();
    assert!(
        text.to_ascii_lowercase()
            .contains("cache-control: no-store")
            || status == 200 && path.ends_with("services"),
        "{text}"
    );
    let body = text.split_once("\r\n\r\n").unwrap().1;
    (status, serde_json::from_str(body).unwrap())
}

#[tokio::test]
async fn a_sessions_socket_hands_out_only_what_it_has() {
    let (g, _, _) = google_with(&[("1//0gD", DRIVE_OK)]).await;
    g.add(input("1//0gD")).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("google.sock");
    let log = dir.path().join("google.jsonl");
    let broker = Broker::start(
        g.clone(),
        &sock,
        &log,
        Grant {
            session: "abcd1234".into(),
            services: vec![Service::Drive],
        },
    )
    .await
    .unwrap();
    let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let (st, v) = get_unix(&sock, "/v1/services").await;
    assert_eq!(st, 200);
    assert_eq!(v, json!({"services": {"drive": {"access": "full"}}}));
    let (st, v) = get_unix(&sock, "/v1/token/drive").await;
    assert_eq!(st, 200);
    assert_eq!(v["access_token"], "ya29.mock-1");
    assert_eq!(v["token_type"], "Bearer");
    assert!(v.get("refresh_token").is_none());
    // Asked again: the same token, and one line in the log for it.
    get_unix(&sock, "/v1/token/drive").await;
    let (st, v) = get_unix(&sock, "/v1/token/colab").await;
    assert_eq!(st, 403);
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("doesn't have Colab on")
    );
    let (st, _) = get_unix(&sock, "/v1/token/gmail").await;
    assert_eq!(st, 404);
    let (st, _) = get_unix(&sock, "/").await;
    assert_eq!(st, 404);

    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(logged.lines().count(), 1, "{logged}");
    assert!(logged.contains("\"service\":\"drive\""));
    assert!(
        !logged.contains("ya29") && !logged.contains("1//"),
        "{logged}"
    );
    assert_eq!(
        std::fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );

    broker.stop().await;
    assert!(!sock.exists());
}

#[tokio::test]
async fn a_socket_without_a_signin_says_so() {
    let (g, _, _) = google_with(&[]).await;
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("google.sock");
    let broker = Broker::start(
        g,
        &sock,
        &dir.path().join("log"),
        Grant {
            session: "s".into(),
            services: vec![Service::Colab],
        },
    )
    .await
    .unwrap();
    let (st, v) = get_unix(&sock, "/v1/token/colab").await;
    assert_eq!(st, 503);
    assert!(v["detail"].as_str().unwrap().contains("No Google sign-in"));
    drop(broker);
    assert!(!sock.exists());
}

#[tokio::test]
async fn the_api_never_echoes_what_it_was_sent() {
    let (g, _, _) = google_with(&[("1//0gD", DRIVE_OK)]).await;
    let app = crate::routes(g.clone());
    let req = |method: &str, uri: &str, body: &str| {
        axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap()
    };
    let res = app
        .clone()
        .oneshot(req(
            "POST",
            "/api/google/credentials",
            "{\"token\": 1//0gSecret",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), 422);
    let body = axum::body::to_bytes(res.into_body(), 1 << 16)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("0gSecret"));

    let res = app
        .clone()
        .oneshot(req(
            "POST",
            "/api/google/credentials",
            r#"{"token": "1//0gD", "label": "Mine"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["cache-control"], "no-store");
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(res.into_body(), 1 << 16)
            .await
            .unwrap(),
    )
    .unwrap();
    let id = body["id"].as_str().unwrap();
    let res = app
        .clone()
        .oneshot(req(
            "POST",
            &format!("/api/google/credentials/{id}/token"),
            "",
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["cache-control"], "no-store");
    let res = app
        .oneshot(req("POST", "/api/google/credentials/../token", ""))
        .await
        .unwrap();
    assert_eq!(res.status(), 404);
}
