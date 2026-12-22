//! The code sessions' HTTP routes (`/api/code*`), as the Python server had them, plus
//! `GET /api/code/sessions/{sid}/inputs` (the input ledger), and connected sessions (peers.rs):
//!
//! ```text
//! POST   /api/code/sessions/{sid}/links {session}        connect two pi sessions
//! DELETE /api/code/sessions/{sid}/links/{other}          disconnect them (their messages go)
//! GET    /api/code/sessions/{sid}/messages?with=&limit=  the messages between them
//! ``` The terminal's WebSocket
//! (`/ws/term/{sid}`) is the server crate's: it is the only place that can make the
//! [`jardin_provenance::HumanInput`]s the terminal accepts.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body as ResponseBody, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use jardin_core::{ApiError, ApiResult};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::io::ReaderStream;

use crate::Code;

type S = State<Arc<Code>>;
type J = ApiResult<axum::Json<Value>>;

fn ok(v: Value) -> J {
    Ok(axum::Json(v))
}

/// Runs blocking work (files, git, SQLite) off the async threads.
async fn blocking<T: Send + 'static>(
    code: &Arc<Code>,
    f: impl FnOnce(&Code) -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    let c = code.clone();
    tokio::task::spawn_blocking(move || f(&c))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
}

/// A JSON body; a malformed one is a 422 with a `detail`, as the UI shows errors.
pub struct Body<T>(pub T);

impl<T: serde::de::DeserializeOwned, St: Send + Sync> axum::extract::FromRequest<St> for Body<T> {
    type Rejection = ApiError;
    async fn from_request(req: axum::extract::Request, state: &St) -> Result<Self, ApiError> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(v)) => Ok(Body(v)),
            Err(e) => Err(ApiError::unprocessable(e.body_text())),
        }
    }
}

fn d120() -> u16 {
    120
}
fn d36() -> u16 {
    36
}
fn yes() -> bool {
    true
}
fn agy() -> String {
    "agy".into()
}

#[derive(Deserialize)]
struct NewSession {
    #[serde(default)]
    title: String,
    #[serde(default)]
    repos: Vec<Value>,
    /// agy's Colab access, or pi's Colab MCP; when not given, a pi session gets what Settings ›
    /// Accounts › Google says new sessions start with.
    colab: Option<bool>,
    /// pi's Google Drive tools; the same default.
    drive: Option<bool>,
    /// pi's Exa search tool shares a key; opt in explicitly.
    exa: Option<bool>,
    /// pi: messages with connected sessions; not given: on.
    sessions: Option<bool>,
    /// GitHub over the session's socket (push and `pr`); opt in explicitly.
    github: Option<bool>,
    /// pi: Jardin's skills (ids), kept as a snapshot from now on.
    #[serde(default)]
    skills: Vec<Value>,
    project: Option<String>,
    account: Option<String>,
    #[serde(default = "agy")]
    agent: String,
    #[serde(default = "yes")]
    start: bool,
    #[serde(default = "d120")]
    cols: u16,
    #[serde(default = "d36")]
    rows: u16,
}

#[derive(Deserialize)]
struct SessionPatch {
    title: Option<String>,
    colab: Option<bool>,
    drive: Option<bool>,
    exa: Option<bool>,
    sessions: Option<bool>,
    github: Option<bool>,
    skills: Option<Vec<Value>>,
    account: Option<String>,
}

#[derive(Deserialize)]
struct Link {
    session: String,
}

#[derive(Deserialize)]
struct With {
    with: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct Size {
    #[serde(default = "d120")]
    cols: u16,
    #[serde(default = "d36")]
    rows: u16,
}

#[derive(Deserialize)]
struct AttachRepo {
    name: String,
    #[serde(default)]
    base: String,
    #[serde(default)]
    branch: String,
}

#[derive(Deserialize)]
struct Files {
    files: Option<bool>,
}

#[derive(Deserialize)]
struct Limit {
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct ImagePath {
    path: String,
}

#[derive(Deserialize)]
struct SigninImport {
    folder: String,
    account: Option<String>,
    #[serde(default)]
    label: String,
    kind: Option<String>,
}

#[derive(Deserialize)]
struct SigninStart {
    account: Option<String>,
    #[serde(default = "agy")]
    kind: String,
    #[serde(default = "d120")]
    cols: u16,
    #[serde(default = "d36")]
    rows: u16,
}

#[derive(Deserialize)]
struct NewProject {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    repos: Vec<Value>,
    /// Which configured project root to put it in (first when omitted).
    root: Option<String>,
}

#[derive(Deserialize)]
struct ProjectPatch {
    description: Option<String>,
    repos: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct CloneRepo {
    repo: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct ExaKey {
    #[serde(default)]
    api_key: String,
}

#[derive(Deserialize)]
struct ProjectFiles {
    #[serde(default)]
    path: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct ProjectFile {
    path: String,
}

#[derive(Deserialize)]
struct SystemInstructionPatch {
    text: Option<String>,
    action: Option<String>,
}

pub fn routes(code: Arc<Code>) -> Router {
    Router::new()
        .route("/api/code", get(overview))
        .route(
            "/api/code/system-instruction",
            get(read_system_instruction).put(update_system_instruction),
        )
        .route("/api/code/sessions", post(create_session))
        .route(
            "/api/code/sessions/{sid}",
            get(read_session)
                .patch(update_session)
                .delete(delete_session),
        )
        .route("/api/code/sessions/{sid}/start", post(start_session))
        .route("/api/code/sessions/{sid}/stop", post(stop_session))
        .route("/api/code/sessions/{sid}/repos", post(attach_repo))
        .route("/api/code/sessions/{sid}/chat", get(session_chat))
        .route(
            "/api/code/sessions/{sid}/chat/{eid}",
            get(session_chat_step),
        )
        .route("/api/code/sessions/{sid}/image", get(session_image))
        .route("/api/code/sessions/{sid}/file", get(session_file))
        .route("/api/code/sessions/{sid}/guard", get(session_guard))
        .route("/api/code/sessions/{sid}/inputs", get(session_inputs))
        .route(
            "/api/code/sessions/{sid}/alarms/{aid}",
            axum::routing::delete(alarm_off),
        )
        .route("/api/code/sessions/{sid}/links", post(connect))
        .route(
            "/api/code/sessions/{sid}/links/{other}",
            axum::routing::delete(disconnect),
        )
        .route("/api/code/sessions/{sid}/messages", get(messages))
        .route("/api/code/sessions/{sid}/files", post(upload_file))
        .route("/api/code/exa", get(exa_status).put(set_exa))
        .route("/api/code/accounts/import", post(import_signin))
        .route(
            "/api/code/accounts/{aid}",
            axum::routing::patch(update_account).delete(forget_account),
        )
        .route("/api/code/signin/start", post(signin_start))
        .route("/api/code/signin/stop", post(signin_stop))
        .route(
            "/api/code/projects",
            get(list_projects).post(create_project),
        )
        .route(
            "/api/code/projects/{name}",
            get(read_project)
                .patch(update_project)
                .delete(delete_project),
        )
        .route("/api/code/projects/{name}/clone", post(clone_repo))
        .route("/api/code/projects/{name}/files", get(project_files))
        .route("/api/code/projects/{name}/file", get(project_file))
        .route("/api/code/projects/{name}/download", get(project_download))
        .with_state(code)
}

async fn overview(State(c): S) -> J {
    ok(blocking(&c, |c| Ok(c.overview())).await?)
}

async fn exa_status(State(c): S) -> J {
    ok(json!({"configured": c.exa_configured()}))
}

async fn read_system_instruction(State(c): S) -> J {
    ok(blocking(&c, |c| c.system_instruction()).await?)
}

async fn update_system_instruction(State(c): S, Body(b): Body<SystemInstructionPatch>) -> J {
    let r = blocking(&c, move |c| {
        if let Some(action) = b.action.as_deref() {
            match action {
                "dismiss" => c.dismiss_system_instruction_changes(),
                "append" => c.append_system_instruction_changes(),
                other => Err(ApiError::bad_request(format!(
                    "Unknown system instruction action: {other} (expected dismiss or append)"
                ))),
            }
        } else if let Some(text) = b.text.as_deref() {
            c.set_system_instruction(text)
        } else {
            Err(ApiError::bad_request(
                "Give the system instruction text, or action: dismiss or append",
            ))
        }
    })
    .await?;
    ok(r)
}

async fn set_exa(State(c): S, Body(b): Body<ExaKey>) -> J {
    let configured = c.set_exa_key(&b.api_key)?;
    ok(json!({"configured": configured}))
}

async fn create_session(State(c): S, Body(b): Body<NewSession>) -> J {
    let (title, repos, project, account, agent) = (b.title, b.repos, b.project, b.account, b.agent);
    let (colab, drive) = (b.colab, b.drive);
    let s = blocking(&c, move |c| {
        let (drive_default, colab_default) = if agent == "pi" {
            c.google_defaults()
        } else {
            (false, false)
        };
        c.create_with(
            &title,
            &repos,
            colab.unwrap_or(colab_default),
            drive.unwrap_or(drive_default),
            b.exa.unwrap_or(false),
            b.sessions.unwrap_or(true),
            b.github.unwrap_or(false),
            &b.skills,
            project.as_deref(),
            account.as_deref(),
            &agent,
        )
    })
    .await?;
    let sid = s["id"].as_str().unwrap_or_default().to_string();
    c.notify(&sid);
    c.notify_projects();
    if b.start {
        if let Err(e) = c.start(&sid, b.cols, b.rows).await {
            return Err(ApiError::bad_request(format!(
                "Created, but not started: {}",
                e.detail
            )));
        }
    }
    ok(c.summary(&sid)?)
}

async fn read_session(State(c): S, Path(sid): Path<String>) -> J {
    ok(blocking(&c, move |c| c.summary(&sid)).await?)
}

async fn update_session(State(c): S, Path(sid): Path<String>, Body(b): Body<SessionPatch>) -> J {
    let had_account = b.account.is_some();
    let s = {
        let sid = sid.clone();
        blocking(&c, move |c| {
            if let Some(a) = &b.account {
                c.set_account(&sid, a)?;
            }
            c.update_with(
                &sid,
                b.title.as_deref(),
                b.colab,
                b.drive,
                b.exa,
                b.sessions,
                b.github,
                b.skills.as_deref(),
            )
        })
        .await?
    };
    c.notify(&sid);
    if had_account {
        c.notify_accounts();
    }
    ok(s)
}

async fn start_session(State(c): S, Path(sid): Path<String>, body: Option<axum::Json<Size>>) -> J {
    c.summary(&sid)?;
    let size = body.map(|b| b.0).unwrap_or(Size {
        cols: 120,
        rows: 36,
    });
    c.start(&sid, size.cols, size.rows).await?;
    ok(c.summary(&sid)?)
}

/// Turning an alarm off (setting one is your input, so it comes through the terminal WebSocket).
async fn alarm_off(State(c): S, Path((sid, aid)): Path<(String, String)>) -> J {
    c.summary(&sid)?;
    c.alarm_off(&sid, &aid)?;
    ok(c.summary(&sid)?)
}

/// Connecting sessions is yours: only here, from a signed-in browser (or your key).
async fn connect(State(c): S, Path(sid): Path<String>, Body(b): Body<Link>) -> J {
    ok(blocking(&c, move |c| c.connect(&sid, b.session.trim())).await?)
}

async fn disconnect(State(c): S, Path((sid, other)): Path<(String, String)>) -> J {
    ok(blocking(&c, move |c| c.disconnect(&sid, &other)).await?)
}

async fn upload_file(State(c): S, Path(sid): Path<String>, headers: HeaderMap, body: Bytes) -> J {
    let raw = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("file");
    let name = percent_encoding::percent_decode_str(raw)
        .decode_utf8_lossy()
        .into_owned();
    let saved = blocking(&c, move |c| c.put_sandbox_file(&sid, &name, &body)).await?;
    ok(saved)
}

async fn messages(State(c): S, Path(sid): Path<String>, Query(q): Query<With>) -> J {
    ok(blocking(&c, move |c| {
        c.messages_between(&sid, q.with.trim(), q.limit.unwrap_or(300))
    })
    .await?)
}

async fn stop_session(State(c): S, Path(sid): Path<String>) -> J {
    c.summary(&sid)?;
    c.stop(&sid, "Stopped by you").await;
    ok(c.summary(&sid)?)
}

async fn attach_repo(State(c): S, Path(sid): Path<String>, Body(b): Body<AttachRepo>) -> J {
    {
        let sid = sid.clone();
        blocking(&c, move |c| c.attach(&sid, &b.name, &b.base, &b.branch)).await?;
    }
    c.notify(&sid);
    ok(c.summary(&sid)?)
}

async fn delete_session(State(c): S, Path(sid): Path<String>, Query(q): Query<Files>) -> J {
    c.summary(&sid)?;
    c.delete(&sid, q.files.unwrap_or(true)).await?;
    c.ui().send(json!({"type": "code_deleted", "id": sid}));
    c.notify_projects();
    ok(json!({"ok": true}))
}

#[derive(Deserialize)]
struct History {
    before: Option<String>,
    conversation: Option<String>,
}

async fn session_chat(State(c): S, Path(sid): Path<String>, Query(q): Query<History>) -> J {
    ok(blocking(&c, move |c| {
        c.chat_page(&sid, q.before.as_deref(), q.conversation.as_deref())
    })
    .await?)
}

async fn session_chat_step(State(c): S, Path((sid, eid)): Path<(String, String)>) -> J {
    ok(blocking(&c, move |c| c.chat_step(&sid, &eid)).await?)
}

async fn session_image(
    State(c): S,
    Path(sid): Path<String>,
    Query(q): Query<ImagePath>,
) -> ApiResult<Response> {
    let path = q.path.clone();
    let (bytes, kind) = blocking(&c, move |c| c.image(&sid, &q.path))
        .await
        .map_err(|e| {
            if e.status == axum::http::StatusCode::NOT_FOUND {
                ApiError::not_found(format!("No such image in the workspace: {path}"))
            } else {
                e
            }
        })?;
    // Sent sandboxed: an SVG opened on its own can't run scripts in this app's origin.
    Ok((
        [
            (header::CONTENT_TYPE, kind),
            (header::CONTENT_SECURITY_POLICY, "sandbox"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        bytes,
    )
        .into_response())
}

async fn session_file(
    State(c): S,
    Path(sid): Path<String>,
    Query(q): Query<ImagePath>,
) -> ApiResult<Response> {
    let path = q.path.clone();
    let (file, size, name) = blocking(&c, move |c| c.session_file(&sid, &q.path))
        .await
        .map_err(|e| {
            if e.status == axum::http::StatusCode::NOT_FOUND {
                ApiError::not_found(format!("No such file in the workspace: {path}"))
            } else {
                e
            }
        })?;
    let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(
        tokio::fs::File::from_std(file),
    ));
    let encoded: String =
        percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let mut r = body.into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    if let Ok(v) = HeaderValue::from_str(&format!(
        "attachment; filename*=UTF-8''{encoded}"
    )) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(r)
}

async fn session_guard(State(c): S, Path(sid): Path<String>, Query(q): Query<Limit>) -> J {
    c.folder(&sid)?;
    let limit = q.limit.unwrap_or(300).min(2000);
    ok(blocking(&c, move |c| {
        Ok(json!({"state": c.guard_state(&sid), "log": c.guard_log(&sid, limit)}))
    })
    .await?)
}

async fn session_inputs(State(c): S, Path(sid): Path<String>, Query(q): Query<Limit>) -> J {
    let limit = q.limit.unwrap_or(200).min(5000);
    ok(blocking(&c, move |c| c.inputs(&sid, limit)).await?)
}

async fn import_signin(State(c): S, Body(b): Body<SigninImport>) -> J {
    let r = blocking(&c, move |c| {
        c.import_account(&b.folder, b.account.as_deref(), &b.label, b.kind.as_deref())
    })
    .await?;
    c.notify_accounts();
    ok(r)
}

async fn update_account(State(c): S, Path(aid): Path<String>, Body(b): Body<Value>) -> J {
    let r = blocking(&c, move |c| c.update_account(&aid, &b)).await?;
    c.notify_accounts();
    ok(r)
}

async fn forget_account(State(c): S, Path(aid): Path<String>) -> J {
    blocking(&c, move |c| c.forget_account(&aid)).await?;
    c.notify_accounts();
    ok(json!({"ok": true}))
}

async fn signin_start(State(c): S, Body(b): Body<SigninStart>) -> J {
    let aid = c
        .start_signin(b.account.as_deref(), b.cols, b.rows, &b.kind)
        .await?;
    c.notify_accounts();
    ok(json!({"ok": true, "account": aid}))
}

async fn signin_stop(State(c): S) -> J {
    let aid = c.signin_account();
    let model = c.signin_pi_model();
    c.stop("account", "Closed").await;
    if let (Some(aid), Some(model)) = (&aid, &model) {
        if c.accounts.account_dir(aid).is_ok() {
            if let Err(e) = c.accounts.set_pi_default_model(aid, &model) {
                tracing::warn!(account = %aid, error = %e.detail, "couldn't save the model selected in pi's terminal");
            }
        }
    }
    let accounts = c.accounts_list();
    let account = accounts
        .iter()
        .find(|a| aid.as_deref().is_some_and(|x| a["id"] == x))
        .cloned();
    ok(json!({"account": account, "accounts": accounts}))
}

async fn list_projects(State(c): S) -> J {
    ok(blocking(&c, |c| Ok(json!(c.projects()))).await?)
}

async fn create_project(State(c): S, Body(b): Body<NewProject>) -> J {
    let r = blocking(&c, move |c| {
        c.create_project_at(&b.name, &b.description, &b.repos, b.root.as_deref())
    })
    .await?;
    c.notify_projects();
    ok(r)
}

async fn read_project(State(c): S, Path(name): Path<String>) -> J {
    ok(blocking(&c, move |c| c.project(&name)).await?)
}

async fn update_project(State(c): S, Path(name): Path<String>, Body(b): Body<ProjectPatch>) -> J {
    let r = blocking(&c, move |c| {
        c.update_project(&name, b.description.as_deref(), b.repos.as_deref())
    })
    .await?;
    c.notify_projects();
    ok(r)
}

async fn project_files(State(c): S, Path(name): Path<String>, Query(q): Query<ProjectFiles>) -> J {
    let limit = q.limit.unwrap_or(500).clamp(1, 5000);
    let path = q.path;
    ok(blocking(&c, move |c| c.project_files(&name, &path, limit)).await?)
}

async fn project_file(
    State(c): S,
    Path(name): Path<String>,
    Query(q): Query<ProjectFile>,
) -> ApiResult<Response> {
    let path = q.path;
    let file = path.rsplit('/').next().unwrap_or("file").to_string();
    let for_preview = path.clone();
    let (bytes, mime) = match blocking(&c, move |c| c.project_file(&name, &for_preview)).await {
        Ok(x) => x,
        Err(e) if e.status == axum::http::StatusCode::PAYLOAD_TOO_LARGE => {
            let encoded =
                percent_encoding::utf8_percent_encode(&path, percent_encoding::NON_ALPHANUMERIC);
            return Ok(Redirect::to(&format!("download?path={encoded}")).into_response());
        }
        Err(e) => return Err(e),
    };
    let encoded: String =
        percent_encoding::utf8_percent_encode(&file, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let disposition = format!("inline; filename*=UTF-8''{encoded}");
    let mut r = bytes.into_response();
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&disposition) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(r)
}

async fn project_download(
    State(c): S,
    Path(name): Path<String>,
    Query(q): Query<ProjectFile>,
) -> ApiResult<Response> {
    let path = q.path;
    let file_name = path.rsplit('/').next().unwrap_or("file").to_string();
    let (file, size) = blocking(&c, move |c| c.project_download(&name, &path)).await?;
    let encoded =
        percent_encoding::utf8_percent_encode(&file_name, percent_encoding::NON_ALPHANUMERIC);
    let stream = ReaderStream::new(tokio::fs::File::from_std(file));
    let mut r = ResponseBody::from_stream(stream).into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded}")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if let Ok(v) = HeaderValue::from_str(&size.to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(r)
}

async fn clone_repo(State(c): S, Path(name): Path<String>, Body(b): Body<CloneRepo>) -> J {
    let token = c.github_token().await?;
    let r = blocking(&c, move |c| {
        c.clone_project_repo_with_token(&name, &b.repo, &b.name, token.as_deref())
    })
    .await?;
    c.notify_projects();
    ok(r)
}

async fn delete_project(State(c): S, Path(name): Path<String>, Query(q): Query<Files>) -> J {
    blocking(&c, move |c| {
        c.delete_project(&name, q.files.unwrap_or(false))
    })
    .await?;
    c.notify_projects();
    ok(json!({"ok": true}))
}
