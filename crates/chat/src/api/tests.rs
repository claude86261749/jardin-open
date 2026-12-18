//! The routes, through the router, as the UI and the end-to-end test call them.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use jardin_core::events::UiHub;
use jardin_core::paths::Paths;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::ChatApp;
use crate::testing::{FakeClock, FakeFunctions};
use crate::util::FixedRandom;

struct T {
    app: Arc<ChatApp>,
    hub: UiHub,
    _dir: tempfile::TempDir,
}

fn setup() -> T {
    let dir = tempfile::tempdir().unwrap();
    let hub = UiHub::new();
    let app = ChatApp::build(
        jardin_store::Db::memory().unwrap(),
        Paths::at(dir.path()),
        hub.clone(),
        jardin_bridge::Bridge::new(),
        Arc::new(FakeFunctions::default()),
        Arc::new(FakeClock::at(1_765_706_400.0)),
        Arc::new(FixedRandom(0.5)),
    )
    .unwrap();
    T {
        app,
        hub,
        _dir: dir,
    }
}

struct Res {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

impl Res {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

impl T {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Res {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        let req = req
            .body(
                body.map(|b| Body::from(b.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap();
        self.send(req).await
    }

    async fn send(&self, req: Request<Body>) -> Res {
        let resp = crate::routes(self.app.clone()).oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        Res {
            status,
            headers,
            body,
        }
    }

    async fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let r = self.call(method, path, body).await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "{method} {path}: {}",
            String::from_utf8_lossy(&r.body)
        );
        r.json()
    }

    async fn upload(&self, name: &str, mime: &str, data: &[u8]) -> Value {
        let req = Request::post("/api/files")
            .header("content-type", mime)
            .header("x-filename", name)
            .body(Body::from(data.to_vec()))
            .unwrap();
        let r = self.send(req).await;
        assert_eq!(r.status, StatusCode::OK);
        r.json()
    }
}

#[tokio::test]
async fn bootstrap_and_a_chat() {
    let t = setup();
    let mut ui = t.hub.subscribe();
    let b = t.ok("GET", "/api/bootstrap", None).await;
    for k in [
        "chats",
        "batches",
        "capabilities",
        "defaults",
        "providers",
        "runner",
        "runnerDefaults",
        "status",
        "hot",
        "functions",
        "skills",
    ] {
        assert!(b.get(k).is_some(), "{k}");
    }
    assert_eq!(b["providers"]["gemini"]["label"], "the Gemini app");
    assert_eq!(b["status"]["bridge"], false);
    assert_eq!(b["runnerDefaults"]["max_tabs"], 4);

    let chat = t
        .ok(
            "POST",
            "/api/chats",
            Some(json!({"settings": {"model": "m"}})),
        )
        .await;
    assert_eq!(chat["title"], "New chat");
    assert_eq!(
        chat["settings"],
        json!({"model": "m", "provider": "aistudio", "controls": {}, "texts": {}, "skills": []})
    );
    let id = chat["id"].as_str().unwrap().to_string();
    assert_eq!(ui.recv().await.unwrap()["type"], "chat");

    let r = t
        .call(
            "POST",
            &format!("/api/chats/{id}/messages"),
            Some(json!({"text": "  "})),
        )
        .await;
    assert_eq!(
        (r.status, r.json()),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "The message is empty"})
        )
    );
    let r = t
        .call(
            "POST",
            &format!("/api/chats/{id}/messages"),
            Some(json!({"text": "x", "attachments": ["nope"]})),
        )
        .await;
    assert_eq!(r.json()["detail"], "Unknown file nope");
    let sent = t
        .ok(
            "POST",
            &format!("/api/chats/{id}/messages"),
            Some(json!({"text": "Hello there\nsecond line"})),
        )
        .await;
    assert_eq!(sent["user"]["status"], "sent");
    assert_eq!(sent["answer"]["status"], "queued");
    assert_eq!(sent["answer"]["files"], json!([]));
    let c = t.ok("GET", &format!("/api/chats/{id}"), None).await;
    assert_eq!(c["title"], "Hello there");
    assert_eq!(c["messages"].as_array().unwrap().len(), 2);

    let r = t.call("GET", "/api/chats/nope", None).await;
    assert_eq!(
        (r.status, r.json()),
        (StatusCode::NOT_FOUND, json!({"detail": "No such chat"}))
    );
    let r = t.call("POST", "/api/messages/nope/cancel", None).await;
    assert_eq!(r.json()["detail"], "No such message");

    // Regenerating keeps the count; editing your first message drops what came after.
    let answer = sent["answer"]["id"].as_str().unwrap();
    let again = t
        .ok("POST", &format!("/api/messages/{answer}/regenerate"), None)
        .await;
    assert_eq!(again["status"], "queued");
    let user = sent["user"]["id"].as_str().unwrap();
    t.ok(
        "POST",
        &format!("/api/messages/{user}/edit"),
        Some(json!({"text": "edited"})),
    )
    .await;
    let c = t.ok("GET", &format!("/api/chats/{id}"), None).await;
    assert_eq!(c["messages"][0]["text"], "edited");
    assert_eq!(c["messages"].as_array().unwrap().len(), 2);
    let r = t
        .call(
            "POST",
            &format!(
                "/api/messages/{}/edit",
                c["messages"][1]["id"].as_str().unwrap()
            ),
            Some(json!({"text": "x"})),
        )
        .await;
    assert_eq!(r.json()["detail"], "Only your own messages can be edited");

    // Cancel a queued answer; then fork at it.
    let a = c["messages"][1]["id"].as_str().unwrap();
    assert_eq!(
        t.ok("POST", &format!("/api/messages/{a}/cancel"), None)
            .await["status"],
        "cancelled"
    );
    let f = t.ok("POST", &format!("/api/messages/{a}/fork"), None).await;
    assert_eq!(f["chat"]["title"], "Hello there (fork)");
    assert_eq!(f["draft"], Value::Null);
    let fid = f["chat"]["id"].as_str().unwrap();
    let fc = t.ok("GET", &format!("/api/chats/{fid}"), None).await;
    assert_eq!(fc["messages"][1]["meta"]["forked_from"], a);
    // Forking at your first message: no chat, the message as the draft.
    let f = t
        .ok("POST", &format!("/api/messages/{user}/fork"), None)
        .await;
    assert_eq!(
        (f["chat"].clone(), f["draft"]["text"].clone()),
        (Value::Null, json!("edited"))
    );
    assert_eq!(f["settings"]["model"], "m");

    t.ok("DELETE", &format!("/api/chats/{id}"), None).await;
    assert_eq!(
        t.call("GET", &format!("/api/chats/{id}"), None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn files_are_served_sandboxed_and_can_be_forgotten() {
    let t = setup();
    let f = t
        .upload("a%20b.html", "text/html", b"<script>1</script>")
        .await;
    assert_eq!(
        (
            f["name"].clone(),
            f["origin"].clone(),
            f["forgotten"].clone()
        ),
        (json!("a b.html"), json!("upload"), json!(false))
    );
    let id = f["id"].as_str().unwrap();
    let r = t.call("GET", &format!("/api/files/{id}"), None).await;
    assert_eq!(r.body, b"<script>1</script>");
    assert_eq!(
        r.headers["content-security-policy"],
        "sandbox allow-scripts allow-forms allow-modals allow-downloads"
    );
    assert_eq!(r.headers["x-content-type-options"], "nosniff");
    assert_eq!(r.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(
        r.headers["content-disposition"],
        "inline; filename*=UTF-8''a%20b.html"
    );
    let r = t
        .call("GET", &format!("/api/files/{id}?download=1"), None)
        .await;
    assert!(r.headers.get("content-security-policy").is_none());
    assert_eq!(
        r.headers["content-disposition"],
        "attachment; filename*=UTF-8''a%20b.html"
    );
    assert_eq!(
        t.ok("GET", "/api/files", None)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    t.ok("DELETE", &format!("/api/files/{id}"), None).await;
    let r = t.call("GET", &format!("/api/files/{id}"), None).await;
    assert_eq!(
        (r.status, r.json()["detail"].clone()),
        (
            StatusCode::GONE,
            json!("a b.html was forgotten: it's no longer on this computer")
        )
    );
    assert_eq!(
        t.call("DELETE", "/api/files/nope", None).await.json()["detail"],
        "No such file"
    );
    let empty = Request::post("/api/files").body(Body::empty()).unwrap();
    assert_eq!(t.send(empty).await.json()["detail"], "Empty file");
}

#[tokio::test]
async fn runner_settings_are_checked() {
    let t = setup();
    let r = t
        .call(
            "PUT",
            "/api/runner-settings",
            Some(json!({"chat_account": 7})),
        )
        .await;
    assert_eq!(
        (r.status, r.json()),
        (
            StatusCode::BAD_REQUEST,
            json!({"detail": "No Google account 7 in the list"})
        )
    );
    let cfg = t.ok("PUT", "/api/runner-settings", Some(json!({"max_tabs": "2", "chat_accounts": [{"n": 3, "label": "Work"}], "chat_account": 3}))).await;
    assert_eq!(cfg["max_tabs"], 2);
    assert_eq!(
        t.ok("GET", "/api/runner-settings", None).await["chat_account"],
        3
    );
    assert_eq!(*t.app.subscribe_config().borrow(), cfg);
    assert_eq!(t.app.config_source().config()["code_max_running"], 2);
    assert_eq!(t.app.config_source().config()["code_nix_daemon"], true);
    let cfg = t
        .ok(
            "PUT",
            "/api/runner-settings",
            Some(json!({"code_nix_daemon": false})),
        )
        .await;
    assert_eq!(cfg["code_nix_daemon"], false);
    assert_eq!(t.app.config_source().config()["code_nix_daemon"], false);
    let b = t.ok("GET", "/api/bootstrap", None).await;
    assert_eq!(b["runner"]["code_nix_daemon"], false);
    assert_eq!(b["runnerDefaults"]["code_nix_daemon"], true);
    let st = t.ok("GET", "/api/bootstrap", None).await["status"].clone();
    assert_eq!(st["account"], json!({"n": 3, "label": "Work"}));
    assert_eq!(st["accounts"][0]["active"], true);
}

#[tokio::test]
async fn skills_are_fixed_once_a_chat_started() {
    let t = setup();
    let skill = "---\nname: \"echo-tutor\"\ndescription: \"For tests\"\n---\n\n# Echo tutor\n\nSay MOCK-SKILL-ON.\n";
    let req = Request::post("/api/skills")
        .header("x-filename", "SKILL.md")
        .body(Body::from(skill))
        .unwrap();
    assert_eq!(t.send(req).await.json()["id"], "echo-tutor");
    let r = t
        .call(
            "POST",
            "/api/chats",
            Some(json!({"settings": {"skills": ["nope"]}})),
        )
        .await;
    assert_eq!(
        (r.status, r.json()["detail"].clone()),
        (StatusCode::BAD_REQUEST, json!("No such skill: nope"))
    );
    let chat = t
        .ok(
            "POST",
            "/api/chats",
            Some(json!({"settings": {"skills": ["echo-tutor"]}})),
        )
        .await;
    assert_eq!(
        chat["settings"]["skills"][0]["text"],
        "# Echo tutor\n\nSay MOCK-SKILL-ON."
    );
    let id = chat["id"].as_str().unwrap();
    // Before the first message they may still change; after, never.
    t.ok(
        "PATCH",
        &format!("/api/chats/{id}"),
        Some(json!({"settings": {"skills": ["echo-tutor"], "model": "x"}})),
    )
    .await;
    t.ok(
        "POST",
        &format!("/api/chats/{id}/messages"),
        Some(json!({"text": "hi"})),
    )
    .await;
    let r = t
        .call(
            "PATCH",
            &format!("/api/chats/{id}"),
            Some(json!({"settings": {"skills": []}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.json()["detail"]
            .as_str()
            .unwrap()
            .starts_with("Skills are chosen when a chat starts")
    );
    // Other settings change, and the skills stay.
    let c = t
        .ok(
            "PATCH",
            &format!("/api/chats/{id}"),
            Some(json!({"settings": {"model": "y"}})),
        )
        .await;
    assert_eq!(c["settings"]["skills"][0]["id"], "echo-tutor");
    t.ok("DELETE", "/api/skills/echo-tutor", None).await;
    assert_eq!(
        t.call("GET", "/api/skills/echo-tutor", None).await.json()["detail"],
        "No such skill"
    );
    assert_eq!(
        t.ok("GET", &format!("/api/chats/{id}"), None).await["settings"]["skills"][0]["id"],
        "echo-tutor"
    );
}

#[tokio::test]
async fn a_batch_from_import_to_export() {
    let t = setup();
    let key = "ab".repeat(32);
    let archive = include_bytes!("../../tests/fixtures/python-batch.tar.gz.enc");
    let no_key = Request::post("/api/batches")
        .body(Body::from(archive.to_vec()))
        .unwrap();
    assert_eq!(
        t.send(no_key).await.json()["detail"],
        "The batch key is missing"
    );
    let req = Request::post("/api/batches")
        .header("x-batch-key", &key)
        .body(Body::from(archive.to_vec()))
        .unwrap();
    let b = t.send(req).await.json();
    assert_eq!(b["counts"], json!({"held": 2, "total": 2}));
    assert!(b["warnings"][0].as_str().unwrap().contains("missing.md"));
    let bid = b["id"].as_str().unwrap();
    let detail = t.ok("GET", &format!("/api/batches/{bid}"), None).await;
    let mut settings = detail["settings"].clone();
    settings["controls"]["select:Thinking Level"] = json!("Low");
    t.ok(
        "PATCH",
        &format!("/api/batches/{bid}"),
        Some(json!({"settings": settings})),
    )
    .await;
    for c in detail["chats"].as_array().unwrap() {
        let chat = t
            .ok(
                "GET",
                &format!("/api/chats/{}", c["id"].as_str().unwrap()),
                None,
            )
            .await;
        assert_eq!(chat["settings"]["controls"]["select:Thinking Level"], "Low");
        assert_eq!(chat["priority"], 1);
    }
    let photo = detail["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["batch_conv"] == "0001-photo")
        .unwrap();
    let msgs = t
        .ok(
            "GET",
            &format!("/api/chats/{}", photo["id"].as_str().unwrap()),
            None,
        )
        .await["messages"]
        .clone();
    assert_eq!(
        msgs[0]["text"],
        "Shared task text.\n\n---\n\nDescribe the photo. MARK-0001"
    );
    assert_eq!(msgs[0]["files"][0]["origin"], "batch");
    assert_eq!(
        t.ok("POST", &format!("/api/batches/{bid}/start"), None)
            .await,
        json!({"started": 2})
    );
    assert_eq!(
        t.ok("POST", &format!("/api/batches/{bid}/pause"), None)
            .await,
        json!({"paused": 2})
    );

    // Finish one answer by hand, then export.
    let answer = msgs[1]["id"].as_str().unwrap();
    let mut meta = serde_json::Map::new();
    meta.insert("plain".into(), json!("{\"ok\": true}"));
    meta.insert("at".into(), json!(1_765_706_400.5));
    let patch = crate::store::MessagePatch::status(crate::store::Status::Done)
        .text("done MARK-0001")
        .meta(meta);
    t.app.store.message_update(answer, patch).unwrap();
    let r = t
        .call(
            "POST",
            &format!("/api/batches/{bid}/export"),
            Some(json!({"key": "wrong"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.json()["detail"]
            .as_str()
            .unwrap()
            .ends_with("The key must be the one the batch was imported with.")
    );
    let r = t
        .call(
            "POST",
            &format!("/api/batches/{bid}/export"),
            Some(json!({"key": key})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        (
            r.headers["x-results"].to_str().unwrap(),
            r.headers["x-pending"].to_str().unwrap()
        ),
        ("1", "1")
    );
    assert_eq!(
        r.headers["content-disposition"],
        "attachment; filename=\"testbatch-results.tar.gz.enc\""
    );
    let (_, files) =
        crate::batch::archive::read_tar(&crate::batch::archive::decrypt(&r.body, &key).unwrap())
            .unwrap();
    let res: Value = serde_json::from_slice(&files["results/0001-photo.json"]).unwrap();
    assert_eq!(res["status"], "done");
    assert_eq!(res["json"], json!({"ok": true}));
    assert_eq!(res["at"], "2025-12-14T10:00:00.500000+00:00");
    assert_eq!(res["thinking"], "Low");
    assert_eq!(res["model"], "gemini-3.8-flash");

    assert_eq!(
        t.ok("POST", &format!("/api/batches/{bid}/cancel"), None)
            .await,
        json!({"cancelled": 1})
    );
    assert_eq!(
        t.ok("POST", &format!("/api/batches/{bid}/retry-failed"), None)
            .await,
        json!({"retried": 1}),
        "the cancelled one"
    );
    t.ok("DELETE", &format!("/api/batches/{bid}"), None).await;
    assert_eq!(
        t.call("GET", &format!("/api/batches/{bid}"), None)
            .await
            .json()["detail"],
        "No such batch"
    );
}

#[tokio::test]
async fn diagnostics_and_usage() {
    let t = setup();
    let st = t.ok("GET", "/api/stats?days=3", None).await;
    assert_eq!(st["days"], 3);
    assert_eq!(st["by_day"].as_array().unwrap().len(), 3);
    assert_eq!(st["by_day"][2]["date"], st["to"]);
    assert_eq!(
        t.call("GET", "/api/stats?days=x", None).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let d = t.ok("GET", "/api/debug", None).await;
    assert!(
        d["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["stack"].to_string().contains("run_forever"))
    );
    assert_eq!(d["bridge"]["connected"], false);
    let u = t.ok("GET", "/api/usage", None).await;
    assert_eq!(
        (u["gemini"].clone(), u["limits"].clone()),
        (Value::Null, json!({}))
    );
    assert_eq!(
        t.ok("POST", "/api/limits/aistudio/clear", None).await,
        json!({"limits": {}})
    );
    let r = t.call("POST", "/api/tab/focus", None).await;
    assert_eq!(
        (r.status, r.json()["detail"].clone()),
        (StatusCode::SERVICE_UNAVAILABLE, json!("No tab is open yet"))
    );
    let pc = t.ok("GET", "/api/page-config", None).await;
    assert!(pc["aistudio"]["selectors"].is_object() && pc["colab"]["selectors"].is_object());
    let defaults = t
        .ok(
            "PUT",
            "/api/defaults",
            Some(json!({"provider": "gemini", "model": "4 Neon"})),
        )
        .await;
    assert_eq!(
        defaults,
        json!({"provider": "gemini", "model": "4 Neon", "controls": {}, "texts": {}})
    );
    assert_eq!(
        t.ok("GET", "/api/bootstrap", None).await["providers"]["gemini"]["defaults"]["model"],
        "4 Neon"
    );
}

#[tokio::test]
async fn the_extensions_messages() {
    let t = setup();
    let pool = &t.app.runner.pool;
    let mut slot = crate::runner::Slot::new(7, "aistudio");
    slot.page_id = Some("p1".into());
    slot.chat_id = Some("c".into());
    slot.dirty = false;
    pool.insert(slot);
    // Junk and unknown messages change nothing.
    for junk in [
        json!(null),
        json!("x"),
        json!({"type": "event"}),
        json!({"type": "event", "event": "odd", "tabId": 7}),
    ] {
        t.app.on_bridge_event(&junk);
    }
    assert_eq!(t.app.runner.hot_chats().len(), 1);
    // A page loaded anew: the tab's chat is gone from it.
    t.app.on_bridge_event(
        &json!({"type": "event", "event": "page_loaded", "tabId": 7, "data": {"pageId": "p2"}}),
    );
    assert!(t.app.runner.hot_chats().is_empty());
    t.app
        .on_bridge_event(&json!({"type": "event", "event": "tab_closed", "tabId": 7, "data": {}}));
    assert!(pool.get(7).is_none());
    assert_eq!(t.app.window_id(), None);
    // Tools' files go into the store, as their public record.
    let f = t
        .app
        .files_sink()
        .add("shot.jpg", "image/jpeg", b"\xff\xd8", "tool")
        .unwrap();
    assert_eq!(
        (f["origin"].clone(), f["forgotten"].clone()),
        (json!("tool"), json!(false))
    );
    let early = crate::file_sink(t.app.store().db().clone(), &Paths::at(t._dir.path())).unwrap();
    assert_eq!(
        early
            .add("shot.jpg", "image/jpeg", b"\xff\xd8", "tool")
            .unwrap()["id"],
        f["id"]
    );
}
