//! The OAuth App sign-in and the session socket's GitHub routes, against a mock GitHub: the
//! code exchange, the token kept on the server, and `pr`/git-credential over the socket.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode, Uri};
use axum::routing::{get, post, put};
use axum::Json;
use http_body_util::BodyExt;
use jardin_core::events::UiHub;
use jardin_github::{Endpoints, Github, RepoGrant, SessionGrant, session_routes};
use jardin_store::Db;
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Clone, Default)]
struct Mock {
    merged: Arc<AtomicBool>,
    opened: Arc<AtomicBool>,
}

fn pr(state: &str, merged: bool) -> Value {
    json!({
        "number": 7, "title": "Add x", "state": state, "merged": merged,
        "html_url": "https://github.com/owner/repo/pull/7",
        "head": {"ref": "session/s1/work", "sha":"abc123", "repo":{"full_name":"Owner/Repo"}}, "base": {"ref": "main"}
    })
}

async fn token(body: axum::body::Bytes) -> Json<Value> {
    let body = String::from_utf8_lossy(&body);
    if body.contains("grant_type=refresh_token") {
        return Json(json!({
            "access_token": "tok-new", "refresh_token": "ref-2", "expires_in": 3600,
            "scope": "repo", "token_type": "bearer"
        }));
    }
    Json(json!({
        "access_token": "tok-123", "refresh_token": "ref-1", "expires_in": 3600,
        "scope": "repo", "token_type": "bearer"
    }))
}

async fn user() -> Json<Value> {
    Json(json!({"login": "octocat", "avatar_url": "https://avatars.example/1"}))
}

async fn list_pulls(State(m): State<Mock>, uri: Uri) -> Json<Value> {
    let q = uri.query().unwrap_or("");
    if q.contains("state=all") || m.opened.load(Ordering::SeqCst) {
        Json(json!([pr("open", false)]))
    } else {
        Json(json!([]))
    }
}

async fn create_pull(State(m): State<Mock>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    if body["title"] == "Unpushed" {
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({
            "message": "Validation Failed", "errors": [{"message": "No commits between main and session/s1/work"}]
        })));
    }
    m.opened.store(true, Ordering::SeqCst);
    (StatusCode::CREATED, Json(pr("open", false)))
}

async fn patch_pull(Json(body): Json<Value>) -> Json<Value> {
    let mut updated = pr("open", false);
    updated["base"]["ref"] = body["base"].clone();
    Json(updated)
}

async fn get_pull(State(m): State<Mock>) -> Json<Value> {
    let merged = m.merged.load(Ordering::SeqCst);
    Json(pr(if merged { "closed" } else { "open" }, merged))
}

async fn merge_pull(State(m): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["sha"], "abc123");
    m.merged.store(true, Ordering::SeqCst);
    Json(json!({"merged": true, "message": "Pull Request successfully merged"}))
}

async fn mock_github() -> String {
    let app = Router::new()
        .route("/login/oauth/access_token", post(token))
        .route("/api/user", get(user))
        .route("/api/repos/owner/repo/pulls", get(list_pulls).post(create_pull))
        .route("/api/repos/owner/repo/pulls/7", get(get_pull).patch(patch_pull))
        .route("/api/repos/owner/repo/pulls/7/merge", put(merge_pull))
        .with_state(Mock::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn oauth_and_session_socket() {
    let base = mock_github().await;
    let db = Db::open(&tempfile::tempdir().unwrap().path().join("state.db")).unwrap();
    let g = Github::with_endpoints(
        db.clone(),
        UiHub::new(),
        Endpoints {
            authorize: format!("{base}/login/oauth/authorize"),
            token: format!("{base}/login/oauth/access_token"),
            api: format!("{base}/api"),
        },
    )
    .unwrap();

    // The OAuth App's settings and the authorize URL (our own state, one use).
    assert!(g.connect_url("https://example.com/api/github/callback").is_err());
    g.set_client("Iv1.test", "shh-secret").unwrap();
    let u = g
        .connect_url("https://example.com/api/github/callback")
        .unwrap();
    let url = reqwest::Url::parse(u["url"].as_str().unwrap()).unwrap();
    let state = url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    assert_eq!(
        url.query_pairs().find(|(k, _)| k == "client_id").unwrap().1,
        "Iv1.test"
    );
    assert!(g.callback("code", "wrong-state").await.is_err());
    let o = g.callback("the-code", &state).await.unwrap();
    assert!(
        g.callback("the-code", &state).await.is_err(),
        "a state works once"
    );
    assert_eq!(o["connected"], true);
    assert_eq!(o["login"], "octocat");
    assert!(!o.to_string().contains("tok-123"));
    assert!(!o.to_string().contains("shh-secret"));
    assert!(o["scopes"].as_array().unwrap().iter().any(|s| s == "repo"));

    // The callback answer lets the page's inline script run in its own origin, so it can tell
    // the Jardin window it is done (and no proxy has to sandbox it).
    let u = g
        .connect_url("https://example.com/api/github/callback")
        .unwrap();
    let url = reqwest::Url::parse(u["url"].as_str().unwrap()).unwrap();
    let state = url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    let res = jardin_github::routes(g.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/api/github/callback?code=the-code&state={state}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let csp = res.headers().get("content-security-policy").unwrap().to_str().unwrap();
    assert!(csp.contains("script-src 'unsafe-inline'"), "{csp}");
    assert!(!csp.contains("sandbox"), "{csp}");

    // A session's socket: only its own repository and branch; no token in any answer but the
    // credential it asks for.
    let app = session_routes(
        g.clone(),
        SessionGrant {
            session: "s1".into(),
            repos: vec![RepoGrant {
                name: "repo".into(),
                slug: "owner/repo".into(),
                base: "main".into(),
                branch: "session/s1/work".into(),
            }],
        },
    );
    let call = |method: &str, path: &str, body: Value| {
        let app = app.clone();
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };

    let (st, v) = call(
        "POST",
        "/github/credential",
        json!({"host": "github.com", "path": "/owner/repo.git"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["username"], "x-access-token");
    assert_eq!(v["password"], "tok-123");
    let (st, _) = call(
        "POST",
        "/github/credential",
        json!({"host": "github.com", "path": "/owner/other.git"}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "other repositories get nothing");
    let (st, _) = call(
        "POST",
        "/github/credential",
        json!({"host": "gitlab.com", "path": "/owner/repo.git"}),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, v) = call(
        "POST",
        "/github/pr",
        json!({"repo": "repo", "branch": "session/s1/work", "title": "Unpushed"}),
    ).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["detail"].as_str().unwrap().contains("push it first"));

    let (st, v) = call(
        "POST",
        "/github/pr",
        json!({"repo": "repo", "branch": "session/s1/work", "title": "Add x", "body": "why"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["number"], 7);
    assert_eq!(v["url"], "https://github.com/owner/repo/pull/7");
    assert_eq!(v["target"], "main");
    let (st, v) = call(
        "POST", "/github/pr",
        json!({"repo": "repo", "branch": "session/s1/work", "title": "Update", "into": "release"}),
    ).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["target"], "release");
    let (st, _) = call(
        "POST",
        "/github/pr",
        json!({"repo": "repo", "branch": "main", "title": "x"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "only the session's own branches");

    let (st, v) = call("GET", "/github/prs", Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v[0]["number"], 7);

    // Merging needs what the user said; with it, the merge happens on GitHub.
    let (st, _) = call("POST", "/github/merge", json!({"repo": "repo", "number": 7})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = call(
        "POST",
        "/github/merge",
        json!({"repo": "repo", "number": 7, "asked": "please merge it"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["state"], "merged");

    // An expired OAuth token is refreshed from the stored refresh token, and the session's git
    // credential gets the refreshed one.
    db.exec("update github_account set token_expires_at=0 where id=1", [])
        .unwrap();
    let (st, v) = call(
        "POST",
        "/github/credential",
        json!({"host": "github.com", "path": "/owner/repo.git"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["password"], "tok-new");
}
