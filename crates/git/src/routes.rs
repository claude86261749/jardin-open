//! The HTTP API for repositories (`/api/repos...`) and pull requests (`/api/prs...`), as the
//! Python server answered it: the same paths, bodies, answers and error texts, and the same
//! pushes to the UI (`{"type": "repos"}`, `{"type": "prs", "pr": ...}`).
//!
//! New here: `POST /api/prs/{id}/merge-request/decline`, a person's "no" to a merge an agent
//! asked for. `POST /api/prs/{id}/merge` is a person's click, and merges what an agent asked
//! for too (see [`crate::pulls`]).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, Uri};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use http_body_util::BodyExt;
use jardin_core::events::UiHub;
use jardin_core::{ApiError, ApiResult};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::error::GitError;
use crate::model::PrState;
use crate::store::{BUNDLE_LIMIT, BUNDLE_TOO_BIG, GitStore, RemoteAction};

#[derive(Clone)]
struct Api {
    git: Arc<GitStore>,
    ui: UiHub,
}

/// Every `/api/repos*` and `/api/prs*` route.
pub fn routes(git: Arc<GitStore>, ui: UiHub) -> Router {
    Router::new()
        .route("/api/repos", get(list_repos).post(create_repo))
        // POST here is only /api/repos/bundle (an upload); GET and DELETE are any repository's,
        // one named "bundle" too.
        .route(
            "/api/repos/{name}",
            get(read_repo).delete(delete_repo).post(import_bundle),
        )
        .route(
            "/api/repos/{name}/branches",
            post(create_branch).delete(delete_branch),
        )
        .route("/api/repos/{name}/default", put(set_default))
        .route("/api/repos/{name}/origin", put(set_origin))
        .route("/api/repos/{name}/push", post(push))
        .route("/api/repos/{name}/pull", post(pull))
        .route("/api/repos/{name}/log", get(log))
        .route("/api/prs", get(list_prs).post(create_pr))
        .route("/api/prs/{pid}", get(read_pr))
        .route("/api/prs/{pid}/{action}", post(pr_action))
        .route(
            "/api/prs/{pid}/merge-request/decline",
            post(decline_merge_request),
        )
        .with_state(Api { git, ui })
}

// ------------------------------------------------------------ helpers

/// Runs store work (git, the database) off the async threads.
async fn blocking<T, F>(f: F) -> ApiResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, GitError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("the store's work failed: {e}")))?
        .map_err(ApiError::from)
}

fn to_json<T: serde::Serialize>(v: T) -> ApiResult<Json<Value>> {
    Ok(Json(
        serde_json::to_value(v).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

/// A JSON body, as FastAPI took it: 422 when it isn't one, or lacks a field.
fn body<T: DeserializeOwned>(bytes: &Bytes) -> ApiResult<T> {
    serde_json::from_slice(bytes)
        .map_err(|e| ApiError::unprocessable(format!("The request's body isn't as expected: {e}")))
}

fn query(uri: &Uri) -> HashMap<String, String> {
    axum::extract::Query::<HashMap<String, String>>::try_from_uri(uri)
        .map(|q| q.0)
        .unwrap_or_default()
}

fn required<'a>(q: &'a HashMap<String, String>, key: &str) -> ApiResult<&'a str> {
    q.get(key)
        .map(String::as_str)
        .ok_or_else(|| ApiError::unprocessable(format!("The query parameter {key} is missing")))
}

fn pr_id(pid: &str) -> ApiResult<i64> {
    pid.parse()
        .map_err(|_| ApiError::unprocessable(format!("Not a pull request id: {pid}")))
}

impl Api {
    fn repos_changed(&self) {
        self.ui.send(json!({"type": "repos"}));
    }

    /// A pull request changed here: its session hears of it, and the UI.
    fn pr_changed(&self, pr: &Value) {
        if let (Some(session), Some(link)) = (
            pr.get("session").and_then(Value::as_str),
            self.git.sessions(),
        ) {
            link.pull_request_changed(session);
        }
        self.ui.send(json!({"type": "prs", "pr": pr}));
        self.repos_changed();
    }

    /// The repository with its pull requests (`GET /api/repos/{name}`).
    async fn repo_with_prs(&self, name: String) -> ApiResult<Json<Value>> {
        let git = self.git.clone();
        let (repo, prs) =
            blocking(move || Ok((git.repo(&name)?, git.pull_requests(Some(&name), None)?))).await?;
        let mut v = serde_json::to_value(repo).map_err(|e| ApiError::internal(e.to_string()))?;
        v["prs"] = serde_json::to_value(prs).map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(Json(v))
    }
}

// ------------------------------------------------------------ repositories

async fn list_repos(State(api): State<Api>) -> ApiResult<Json<Value>> {
    let git = api.git.clone();
    to_json(blocking(move || git.repos()).await?)
}

#[derive(Deserialize)]
struct NewRepo {
    name: String,
    #[serde(default)]
    description: String,
    /// Import this folder (a git repository, or plain files); empty: a new repository.
    #[serde(default)]
    folder: String,
}

async fn create_repo(State(api): State<Api>, raw: Bytes) -> ApiResult<Json<Value>> {
    let b: NewRepo = body(&raw)?;
    let git = api.git.clone();
    let repo = blocking(move || {
        let folder = b.folder.trim();
        if folder.is_empty() {
            git.create(&b.name, &b.description, "main")
        } else {
            git.import_folder(&b.name, folder, &b.description)
        }
    })
    .await?;
    api.repos_changed();
    to_json(repo)
}

/// `POST /api/repos/bundle?name=&description=` with the bundle as the body, streamed to a file.
async fn import_bundle(
    State(api): State<Api>,
    Path(name): Path<String>,
    uri: Uri,
    data: Body,
) -> ApiResult<Json<Value>> {
    if name != "bundle" {
        return Err(ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
        ));
    }
    let q = query(&uri);
    let repo_name = required(&q, "name")?.to_string();
    let description = q.get("description").cloned().unwrap_or_default();
    let incoming = {
        let git = api.git.clone();
        blocking(move || git.incoming()).await?
    };
    let mut file = tokio::fs::File::from_std(incoming.reopen()?);
    let (mut size, mut stream) = (0u64, data);
    while let Some(frame) = stream.frame().await {
        let frame =
            frame.map_err(|e| ApiError::bad_request(format!("The upload broke off: {e}")))?;
        if let Ok(chunk) = frame.into_data() {
            size += chunk.len() as u64;
            if size > BUNDLE_LIMIT {
                return Err(ApiError::bad_request(BUNDLE_TOO_BIG));
            }
            file.write_all(&chunk).await?;
        }
    }
    file.flush().await?;
    if size == 0 {
        return Err(ApiError::bad_request("No bundle"));
    }
    let git = api.git.clone();
    let repo =
        blocking(move || git.import_bundle_file(&repo_name, incoming.path(), &description)).await?;
    api.repos_changed();
    to_json(repo)
}

async fn read_repo(State(api): State<Api>, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    api.repo_with_prs(name).await
}

async fn delete_repo(State(api): State<Api>, Path(name): Path<String>) -> ApiResult<Json<Value>> {
    let used = api
        .git
        .sessions()
        .map(|l| l.running_sessions_using(&name))
        .unwrap_or_default();
    if !used.is_empty() {
        return Err(ApiError::bad_request(format!(
            "A running session uses {name}; stop it first"
        )));
    }
    let git = api.git.clone();
    blocking(move || git.delete(&name)).await?;
    api.repos_changed();
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct NewBranch {
    name: String,
    #[serde(default)]
    start: String,
}

async fn create_branch(
    State(api): State<Api>,
    Path(name): Path<String>,
    raw: Bytes,
) -> ApiResult<Json<Value>> {
    let b: NewBranch = body(&raw)?;
    let (git, repo) = (api.git.clone(), name.clone());
    blocking(move || {
        // From the default branch unless another start is given.
        let start = if b.start.is_empty() && git.exists(&repo) {
            git.default_branch(&git.path(&repo)?)?
        } else {
            b.start
        };
        git.create_branch(&repo, &b.name, &start)
    })
    .await?;
    api.repos_changed();
    api.repo_with_prs(name).await
}

async fn delete_branch(
    State(api): State<Api>,
    Path(name): Path<String>,
    uri: Uri,
) -> ApiResult<Json<Value>> {
    let branch = required(&query(&uri), "branch")?.to_string();
    let (git, repo) = (api.git.clone(), name.clone());
    blocking(move || git.delete_branch(&repo, &branch)).await?;
    api.repos_changed();
    api.repo_with_prs(name).await
}

#[derive(Deserialize)]
struct DefaultBranch {
    branch: String,
}

async fn set_default(
    State(api): State<Api>,
    Path(name): Path<String>,
    raw: Bytes,
) -> ApiResult<Json<Value>> {
    let b: DefaultBranch = body(&raw)?;
    let (git, repo) = (api.git.clone(), name.clone());
    blocking(move || git.set_default(&repo, &b.branch)).await?;
    api.repos_changed();
    api.repo_with_prs(name).await
}

#[derive(Deserialize)]
struct Origin {
    #[serde(default)]
    url: String,
}

async fn set_origin(
    State(api): State<Api>,
    Path(name): Path<String>,
    raw: Bytes,
) -> ApiResult<Json<Value>> {
    let b: Origin = body(&raw)?;
    let (git, repo) = (api.git.clone(), name.clone());
    blocking(move || git.set_origin(&repo, &b.url)).await?;
    api.repo_with_prs(name).await
}

#[derive(Deserialize)]
struct Remote {
    #[serde(default)]
    branches: Vec<String>,
    /// Every branch but the sessions' `session/...`.
    #[serde(default)]
    all: bool,
}

async fn remote(
    api: &Api,
    name: String,
    action: RemoteAction,
    raw: Bytes,
) -> ApiResult<Json<Value>> {
    let b: Remote = body(&raw)?;
    let git = api.git.clone();
    to_json(blocking(move || git.remote(&name, action, &b.branches, b.all)).await?)
}

/// With your own git (credential helpers, ssh keys), as in your terminal.
async fn push(
    State(api): State<Api>,
    Path(name): Path<String>,
    raw: Bytes,
) -> ApiResult<Json<Value>> {
    remote(&api, name, RemoteAction::Push, raw).await
}

/// Fast-forward only, with your own git.
async fn pull(
    State(api): State<Api>,
    Path(name): Path<String>,
    raw: Bytes,
) -> ApiResult<Json<Value>> {
    let r = remote(&api, name, RemoteAction::Pull, raw).await?;
    api.repos_changed();
    Ok(r)
}

async fn log(State(api): State<Api>, Path(name): Path<String>, uri: Uri) -> ApiResult<Json<Value>> {
    let q = query(&uri);
    let rev = q.get("ref").cloned().unwrap_or_default();
    let limit: i64 = match q.get("limit") {
        Some(l) => l
            .parse()
            .map_err(|_| ApiError::unprocessable(format!("limit isn't a number: {l}")))?,
        None => 50,
    };
    let limit = limit.clamp(0, 500) as usize;
    let git = api.git.clone();
    to_json(
        blocking(move || {
            let rev = if rev.is_empty() {
                git.default_branch(&git.path(&name)?)?
            } else {
                rev
            };
            git.log(&name, &rev, limit, None)
        })
        .await?,
    )
}

// ------------------------------------------------------------ pull requests

async fn list_prs(State(api): State<Api>, uri: Uri) -> ApiResult<Json<Value>> {
    let q = query(&uri);
    let pick = |k: &str| q.get(k).filter(|v| !v.is_empty()).cloned();
    let (repo, state) = (pick("repo"), pick("state"));
    let git = api.git.clone();
    to_json(blocking(move || git.pull_requests(repo.as_deref(), state.as_deref())).await?)
}

#[derive(Deserialize)]
struct NewPr {
    repo: String,
    source: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
}

async fn create_pr(State(api): State<Api>, raw: Bytes) -> ApiResult<Json<Value>> {
    let b: NewPr = body(&raw)?;
    let git = api.git.clone();
    let pr = blocking(move || git.open_pr(&b.repo, &b.source, &b.target, &b.title, &b.body, None))
        .await?;
    api.ui.send(json!({"type": "prs", "pr": pr}));
    Ok(Json(pr))
}

async fn read_pr(State(api): State<Api>, Path(pid): Path<String>) -> ApiResult<Json<Value>> {
    let id = pr_id(&pid)?;
    let git = api.git.clone();
    Ok(Json(blocking(move || git.pr_detail(id)).await?))
}

/// Merge (a person's click), close or reopen.
async fn pr_action(
    State(api): State<Api>,
    Path((pid, action)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let id = pr_id(&pid)?;
    let git = api.git.clone();
    let pr = match action.as_str() {
        "merge" => blocking(move || git.merge(id, None)).await?,
        "close" => blocking(move || git.set_state(id, PrState::Closed)).await?,
        "reopen" => blocking(move || git.set_state(id, PrState::Open)).await?,
        _ => return Err(ApiError::not_found("No such action")),
    };
    api.pr_changed(&pr);
    Ok(Json(pr))
}

/// A person's "no" to the merge an agent asked for.
async fn decline_merge_request(
    State(api): State<Api>,
    Path(pid): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = pr_id(&pid)?;
    let git = api.git.clone();
    let pr = blocking(move || git.decline_merge_request(id)).await?;
    api.pr_changed(&pr);
    Ok(Json(pr))
}
