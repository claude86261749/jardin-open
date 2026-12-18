//! The HTTP API over the store, as the UI and the end-to-end tests use it.

mod common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{bundle, commit, store, tip, tmp};
use http_body_util::BodyExt;
use jardin_core::events::UiHub;
use jardin_git::{GitStore, SessionLink, routes};
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use tower::ServiceExt;

struct Api {
    app: Router,
    git: Arc<GitStore>,
    ui: Receiver<Arc<Value>>,
    _tmp: tempfile::TempDir,
    tmp: std::path::PathBuf,
}

fn api() -> Api {
    let (keep, tmp) = tmp();
    let git = Arc::new(store(&tmp.join("data")));
    let hub = UiHub::new();
    let ui = hub.subscribe();
    Api {
        app: routes(git.clone(), hub),
        git,
        ui,
        _tmp: keep,
        tmp,
    }
}

impl Api {
    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri(uri);
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        self.send(req).await
    }

    async fn send(&self, req: Request<Body>) -> (StatusCode, Value) {
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// What was pushed to the UI since the last call.
    fn pushed(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(m) = self.ui.try_recv() {
            // As the UI gets it: as text (so times compare as the answers' do, after parsing).
            out.push(serde_json::from_str(&m.to_string()).unwrap());
        }
        out
    }

    /// `demo` with a session's branch handed back and a pull request from it (session s1).
    fn session_pr(&self) -> i64 {
        self.git.create("demo", "", "main").unwrap();
        let work = self.tmp.join("work");
        // On an Arc, `.clone_into` would be ToOwned's: name the store's own.
        GitStore::clone_into(
            &self.git,
            "demo",
            &work,
            "main",
            "session/s1/work",
            "s1",
            "s1@local",
        )
        .unwrap();
        commit(&work, "hello.txt", "hello\n", "add hello");
        let b = self.tmp.join("s1.bundle");
        bundle(&work, &b, &["session/s1/work"]);
        self.git
            .import_session_branch("demo", &b, "session/s1/work", "s1")
            .unwrap();
        self.git
            .open_pr(
                "demo",
                "session/s1/work",
                "main",
                "Add hello",
                "",
                Some("s1"),
            )
            .unwrap()["id"]
            .as_i64()
            .unwrap()
    }
}

#[derive(Default)]
struct FakeSessions {
    running: Vec<String>,
    changed: Mutex<Vec<String>>,
}

impl SessionLink for FakeSessions {
    fn running_sessions_using(&self, _repo: &str) -> Vec<String> {
        self.running.clone()
    }
    fn pull_request_changed(&self, session: &str) {
        self.changed.lock().unwrap().push(session.to_string());
    }
}

#[tokio::test]
async fn the_log_never_writes_a_file() {
    let api = api();
    api.git.create("demo", "", "main").unwrap();
    let target = api.tmp.join("written");
    for rev in [
        format!("--output={}", target.display()),
        format!("--output%3D{}", target.display()),
    ] {
        let (status, body) = api
            .call("GET", &format!("/api/repos/demo/log?ref={rev}"), None)
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["detail"]
                .as_str()
                .unwrap()
                .contains("isn't a branch or commit of demo"),
            "{body}"
        );
    }
    assert!(!target.exists(), "git log --output wrote the file");
    let (status, body) = api.call("GET", "/api/repos/demo/log", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body[0]["subject"], "Initial commit");
    // A repository that isn't there is the person's mistake (Python answered 500 here).
    let (status, _) = api.call("GET", "/api/repos/nope/log", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn repositories_and_branches() {
    let mut api = api();
    let (status, r) = api
        .call(
            "POST",
            "/api/repos",
            Some(json!({"name": "demo", "description": "d"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(
        (
            r["name"].as_str(),
            r["default"].as_str(),
            r["description"].as_str()
        ),
        (Some("demo"), Some("main"), Some("d"))
    );
    assert_eq!(r["branches"][0]["name"], "main");
    assert!(r["git"].is_string());
    assert_eq!(api.pushed(), [json!({"type": "repos"})]);

    let (status, r) = api
        .call("POST", "/api/repos", Some(json!({"name": "demo"})))
        .await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("A repository 'demo' already exists")
        )
    );
    let (status, _) = api
        .call(
            "POST",
            "/api/repos",
            Some(json!({"description": "no name"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, r) = api
        .call(
            "POST",
            "/api/repos/demo/branches",
            Some(json!({"name": "dev"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["branches"].as_array().unwrap().len(), 2);
    assert_eq!(r["prs"], json!([]));
    let (status, r) = api
        .call(
            "POST",
            "/api/repos/demo/branches",
            Some(json!({"name": "-x"})),
        )
        .await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("Not a usable branch name: '-x'")
        )
    );
    let (status, r) = api
        .call(
            "PUT",
            "/api/repos/demo/default",
            Some(json!({"branch": "dev"})),
        )
        .await;
    assert_eq!(
        (status, r["default"].as_str()),
        (StatusCode::OK, Some("dev"))
    );
    let (status, r) = api
        .call("DELETE", "/api/repos/demo/branches?branch=main", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    let (status, _) = api.call("DELETE", "/api/repos/demo/branches", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, r) = api
        .call(
            "PUT",
            "/api/repos/demo/origin",
            Some(json!({"url": "--upload-pack=x"})),
        )
        .await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (StatusCode::BAD_REQUEST, Some("That isn't a git URL"))
    );
    let (status, r) = api
        .call("POST", "/api/repos/demo/push", Some(json!({})))
        .await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("demo has no origin: set it first")
        )
    );

    let (status, list) = api.call("GET", "/api/repos", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list[0]["branch_count"], 1);
    assert!(list[0].get("branches").is_none());

    // A running session keeps its repository.
    api.git.link_sessions(Arc::new(FakeSessions {
        running: vec!["s1".into()],
        ..Default::default()
    }));
    let (status, r) = api.call("DELETE", "/api/repos/demo", None).await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("A running session uses demo; stop it first")
        )
    );
    api.git.link_sessions(Arc::new(FakeSessions::default()));
    let (status, r) = api.call("DELETE", "/api/repos/demo", None).await;
    assert_eq!((status, r), (StatusCode::OK, json!({"ok": true})));
    let (status, r) = api.call("GET", "/api/repos/demo", None).await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (StatusCode::BAD_REQUEST, Some("No repository 'demo'"))
    );
}

#[tokio::test]
async fn bringing_a_folder_but_not_the_data_folder() {
    let api = api();
    let data = api.tmp.join("data");
    std::fs::create_dir_all(data.join("keys")).unwrap();
    std::fs::write(data.join("keys/token"), "secret").unwrap();
    let (status, r) = api
        .call(
            "POST",
            "/api/repos",
            Some(json!({"name": "keys", "folder": data.join("keys")})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{r}");
    assert!(r["detail"].as_str().unwrap().contains("data folder"), "{r}");
    assert!(!api.git.exists("keys"));

    let mine = api.tmp.join("mine");
    std::fs::create_dir(&mine).unwrap();
    std::fs::write(mine.join("a.txt"), "a\n").unwrap();
    let (status, r) = api
        .call(
            "POST",
            "/api/repos",
            Some(json!({"name": "mine", "folder": format!(" {} ", mine.display())})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["branches"][0]["subject"], "Import of mine");
    let (status, r) = api
        .call(
            "POST",
            "/api/repos",
            Some(json!({"name": "x", "folder": "/no/such/folder"})),
        )
        .await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("/no/such/folder isn't a folder")
        )
    );
}

#[tokio::test]
async fn bundles_upload_and_a_repository_named_bundle() {
    let api = api();
    let src = api.tmp.join("src");
    std::fs::create_dir(&src).unwrap();
    common::git(&src, &["init", "-q", "-b", "trunk"]);
    commit(&src, "a.txt", "one\n", "first");
    let b = api.tmp.join("b.bundle");
    bundle(&src, &b, &["--all"]);

    let req = |uri: &str, body: Vec<u8>| {
        Request::builder()
            .method("POST")
            .uri(uri)
            .body(Body::from(body))
            .unwrap()
    };
    let (status, r) = api
        .send(req(
            "/api/repos/bundle?name=up&description=from%20a%20bundle",
            std::fs::read(&b).unwrap(),
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(
        (r["name"].as_str(), r["description"].as_str()),
        (Some("up"), Some("from a bundle"))
    );
    let (status, r) = api.send(req("/api/repos/bundle?name=empty", vec![])).await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (StatusCode::BAD_REQUEST, Some("No bundle"))
    );
    let (status, _) = api.send(req("/api/repos/bundle", b"x".to_vec())).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = api.send(req("/api/repos/up", b"x".to_vec())).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    // "bundle" is a repository name like any other.
    api.git.create("bundle", "", "main").unwrap();
    let (status, r) = api.call("GET", "/api/repos/bundle", None).await;
    assert_eq!(
        (status, r["name"].as_str()),
        (StatusCode::OK, Some("bundle"))
    );
}

#[tokio::test]
async fn pull_requests_merge_close_reopen() {
    let mut api = api();
    let sessions = Arc::new(FakeSessions::default());
    api.git.link_sessions(sessions.clone());
    api.git.create("demo", "", "main").unwrap();
    api.git.create_branch("demo", "dev", "main").unwrap();
    let (status, r) = api
        .call(
            "POST",
            "/api/prs",
            Some(json!({"repo": "demo", "source": "dev"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(
        (
            r["number"].as_i64(),
            r["target"].as_str(),
            r["title"].as_str()
        ),
        (Some(1), Some("main"), Some("dev"))
    );
    assert!(r["merge_request"].is_null());
    let id = r["id"].as_i64().unwrap();
    assert_eq!(api.pushed(), [json!({"type": "prs", "pr": r})]);

    let (status, d) = api.call("GET", &format!("/api/prs/{id}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(d["mergeable"]["kind"], "nothing", "{d}");
    let (status, _) = api.call("GET", "/api/prs/x", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, r) = api.call("GET", "/api/prs/99", None).await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (StatusCode::BAD_REQUEST, Some("No pull request 99"))
    );
    let (status, r) = api
        .call("POST", &format!("/api/prs/{id}/explode"), None)
        .await;
    assert_eq!(
        (status, r["detail"].as_str()),
        (StatusCode::NOT_FOUND, Some("No such action"))
    );
    let (status, r) = api
        .call("POST", &format!("/api/prs/{id}/merge"), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(r["detail"], "main already has every commit of dev");

    let (status, r) = api
        .call("POST", &format!("/api/prs/{id}/close"), None)
        .await;
    assert_eq!(
        (status, r["state"].as_str()),
        (StatusCode::OK, Some("closed"))
    );
    assert_eq!(
        api.pushed(),
        [json!({"type": "prs", "pr": r}), json!({"type": "repos"})]
    );
    let (status, r) = api
        .call("POST", &format!("/api/prs/{id}/reopen"), None)
        .await;
    assert_eq!(
        (status, r["state"].as_str()),
        (StatusCode::OK, Some("open"))
    );
    let (status, list) = api.call("GET", "/api/prs?state=open&repo=demo", None).await;
    assert_eq!(
        (status, list.as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    let (_, list) = api.call("GET", "/api/prs?state=merged", None).await;
    assert_eq!(list, json!([]));
    assert!(
        sessions.changed.lock().unwrap().is_empty(),
        "not a session's pull request"
    );
}

#[tokio::test]
async fn an_agents_merge_waits_for_a_persons_click() {
    let mut api = api();
    let sessions = Arc::new(FakeSessions::default());
    api.git.link_sessions(sessions.clone());
    let id = api.session_pr();
    let p = api.git.path("demo").unwrap();
    let main = tip(&p, "main");

    // The agent asks (the code-session crate calls this): nothing is merged.
    let asked = api
        .git
        .request_merge(id, "session s1", "merge it please")
        .unwrap();
    assert_eq!(asked["state"], "open");
    assert_eq!(tip(&p, "main"), main);
    let (_, shown) = api.call("GET", &format!("/api/prs/{id}"), None).await;
    assert_eq!(
        shown["merge_request"]["asked"], "merge it please",
        "the UI sees what was asked"
    );
    api.pushed();

    // The person declines.
    let (status, r) = api
        .call(
            "POST",
            &format!("/api/prs/{id}/merge-request/decline"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert!(r["merge_request"].is_null() && r["state"] == "open");
    assert_eq!(
        api.pushed(),
        [json!({"type": "prs", "pr": r}), json!({"type": "repos"})]
    );
    assert_eq!(*sessions.changed.lock().unwrap(), ["s1"]);
    let (status, r) = api
        .call(
            "POST",
            &format!("/api/prs/{id}/merge-request/decline"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{r}");

    // The agent asks again; the person merges.
    api.git
        .request_merge(id, "session s1", "now merge")
        .unwrap();
    let (status, r) = api
        .call("POST", &format!("/api/prs/{id}/merge"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["state"], "merged");
    assert!(r["merge_request"].is_null());
    assert_eq!(
        r["merged_by"],
        "you, as asked by the agent in session s1: now merge"
    );
    assert_ne!(tip(&p, "main"), main);
    assert_eq!(
        api.pushed(),
        [json!({"type": "prs", "pr": r}), json!({"type": "repos"})]
    );
    assert_eq!(*sessions.changed.lock().unwrap(), ["s1", "s1"]);
}
