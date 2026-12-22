//! What a code session may ask of the server's GitHub connection, over the session's own Jardin
//! socket (only that sandbox mounts it, and it closes when the session stops):
//!
//! - `POST /github/credential`: git asks for the push credential for the session's own
//!   repositories (a per-request secret in the credential helper, never a file or an env var);
//! - `POST /github/pr`: open (or update) a pull request from the session's branch;
//! - `GET /github/prs`: all pull requests in the session's attached repositories, for `pr status`;
//! - `POST /github/merge`: merge a pull request in an attached repository, with what the user
//!   said asking for it (`asked`);
//! - `POST /github/close`: close a pull request in an attached repository.
//!
//! Every request is checked against the session's grant: only its repositories. Opening a pull
//! request is limited to the session's own `session/<id>/...` branches; seeing, merging and
//! closing may act on any pull request in an attached repository.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use jardin_core::{ApiError, ApiResult};
use serde_json::{Value, json};

use crate::github::Github;
use crate::git;

/// A repository a session works on, as its grant lets it use it.
#[derive(Debug, Clone)]
pub struct RepoGrant {
    pub name: String,
    /// `owner/repo` on GitHub.
    pub slug: String,
    pub base: String,
    pub branch: String,
}

#[derive(Debug, Clone)]
pub struct Grant {
    pub session: String,
    pub repos: Vec<RepoGrant>,
}

#[derive(Clone)]
struct Ctx {
    github: Arc<Github>,
    grant: Grant,
}

/// The GitHub routes of one session's socket.
pub fn session_routes(github: Arc<Github>, grant: Grant) -> Router {
    Router::new()
        .route("/github/credential", post(credential))
        .route("/github/pr", post(open_pr))
        .route("/github/prs", get(list_prs))
        .route("/github/merge", post(merge))
        .route("/github/close", post(close))
        .with_state(Ctx { github, grant })
}

fn parse(bytes: &Bytes) -> ApiResult<Value> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes)
        .map_err(|e| ApiError::bad_request(format!("The request isn't JSON: {e}")))
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

impl Ctx {
    fn repo(&self, name: &str) -> ApiResult<&RepoGrant> {
        self.grant
            .repos
            .iter()
            .find(|r| r.name == name)
            .ok_or_else(|| {
                ApiError::bad_request(format!("{name} isn't one of this session's repositories"))
            })
    }

    /// A branch this session may open a pull request from.
    fn branch_ok(&self, branch: &str) -> ApiResult<()> {
        git::check_branch(branch, &self.grant.session)
            .map_err(|e| ApiError::bad_request(format!("{e} (this session's branches are session/{}/...)", self.grant.session)))
    }
}

/// `POST /github/credential` {host, path} → {username, password}.
async fn credential(State(ctx): State<Ctx>, raw: Bytes) -> ApiResult<Json<Value>> {
    let v = parse(&raw)?;
    let host = text(&v, "host");
    if !host.eq_ignore_ascii_case("github.com") {
        return Err(ApiError::forbidden("Jardin only lends its GitHub credential for github.com"));
    }
    let path = text(&v, "path").trim().trim_start_matches('/').to_lowercase();
    let path = path.strip_suffix(".git").unwrap_or(&path);
    if path.is_empty() {
        return Err(ApiError::forbidden(
            "No repository path was given: Jardin lends its GitHub credential for this session's repositories only",
        ));
    }
    let Some(grant) = ctx
        .grant
        .repos
        .iter()
        .find(|r| r.slug.to_lowercase() == path)
    else {
        return Err(ApiError::forbidden(format!(
            "{path} isn't one of this session's repositories"
        )));
    };
    let token = ctx.github.token().await?;
    tracing::info!(session = %ctx.grant.session, repo = %grant.slug, "handed the session a push credential");
    Ok(Json(
        json!({"username": "x-access-token", "password": token}),
    ))
}

/// `POST /github/pr` {repo, branch, into?, title, body} → the pull request.
async fn open_pr(State(ctx): State<Ctx>, raw: Bytes) -> ApiResult<Json<Value>> {
    let v = parse(&raw)?;
    let repo = ctx.repo(text(&v, "repo"))?.clone();
    let branch = text(&v, "branch").trim().to_string();
    ctx.branch_ok(&branch)?;
    let into = text(&v, "into").trim();
    let into = if into.is_empty() {
        repo.base.clone()
    } else {
        into.to_string()
    };
    if into == branch {
        return Err(ApiError::bad_request(
            "A pull request needs two different branches",
        ));
    }
    // The target branch is an ordinary branch; just keep it from being an option or a path.
    if into.starts_with('-') || into.len() > 240 || into.contains(['\n', '\r', ' ', '\t']) {
        return Err(ApiError::bad_request("That isn't a branch name"));
    }
    let title: String = text(&v, "title").trim().chars().take(200).collect();
    if title.is_empty() {
        return Err(ApiError::bad_request("Give the pull request a title (--title)"));
    }
    let body: String = text(&v, "body").chars().take(20000).collect();
    let pr = ctx
        .github
        .create_or_update_pr(&repo.slug, &branch, &into, &title, &body)
        .await?;
    tracing::info!(session = %ctx.grant.session, repo = %repo.slug, number = ?pr["number"], "pull request opened or updated");
    Ok(Json(pr))
}

/// `GET /github/prs` → all pull requests in the session's attached repositories.
async fn list_prs(State(ctx): State<Ctx>) -> ApiResult<Json<Value>> {
    let mut out: Vec<Value> = Vec::new();
    for repo in &ctx.grant.repos {
        match ctx.github.list_prs(&repo.slug, None).await {
            Ok(prs) => out.extend(prs),
            Err(e) => return Err(e),
        }
    }
    Ok(Json(Value::Array(out)))
}

/// `POST /github/merge` {repo, number, asked} → the merged pull request.
async fn merge(State(ctx): State<Ctx>, raw: Bytes) -> ApiResult<Json<Value>> {
    let v = parse(&raw)?;
    let repo = ctx.repo(text(&v, "repo"))?.clone();
    let number = v
        .get("number")
        .and_then(|n| {
            n.as_i64()
                .or_else(|| n.as_str().and_then(|s| s.parse().ok()))
        })
        .ok_or_else(|| ApiError::bad_request("Give the pull request's number (--number N)"))?;
    if number <= 0 {
        return Err(ApiError::bad_request("That isn't a pull request number"));
    }
    let asked: String = text(&v, "asked")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect();
    if asked.is_empty() {
        return Err(ApiError::bad_request(
            "pr merge needs --asked: what the user said when asking for the merge",
        ));
    }
    let pr = ctx.github.get_pr(&repo.slug, number).await?;
    let sha = pr.pointer("/head/sha").and_then(Value::as_str).filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad_request("GitHub didn't report the PR's head commit"))?;
    let merged = ctx.github.merge_pr(&repo.slug, number, sha).await?;
    tracing::info!(session = %ctx.grant.session, repo = %repo.slug, number, asked = %asked, "the agent merged a pull request as the user asked");
    Ok(Json(merged))
}

/// `POST /github/close` {repo, number, asked?} → the closed pull request.
async fn close(State(ctx): State<Ctx>, raw: Bytes) -> ApiResult<Json<Value>> {
    let v = parse(&raw)?;
    let repo = ctx.repo(text(&v, "repo"))?.clone();
    let number = v
        .get("number")
        .and_then(|n| {
            n.as_i64()
                .or_else(|| n.as_str().and_then(|s| s.parse().ok()))
        })
        .ok_or_else(|| ApiError::bad_request("Give the pull request's number (--number N)"))?;
    if number <= 0 {
        return Err(ApiError::bad_request("That isn't a pull request number"));
    }
    let asked: String = text(&v, "asked")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect();
    let pr = ctx.github.close_pr(&repo.slug, number).await?;
    tracing::info!(session = %ctx.grant.session, repo = %repo.slug, number, asked = %asked, "the agent closed a pull request");
    Ok(Json(pr))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant() -> Grant {
        Grant {
            session: "3cfe68e0".into(),
            repos: vec![RepoGrant {
                name: "repo".into(),
                slug: "owner/repo".into(),
                base: "main".into(),
                branch: "session/3cfe68e0/work".into(),
            }],
        }
    }

    #[test]
    fn only_this_sessions_repositories_and_branches() {
        let ctx = Ctx {
            github: Github::with_endpoints(
                jardin_store::Db::open(&tempfile::tempdir().unwrap().path().join("s.db")).unwrap(),
                jardin_core::events::UiHub::new(),
                crate::Endpoints::default(),
            )
            .unwrap(),
            grant: grant(),
        };
        assert!(ctx.repo("repo").is_ok());
        assert!(ctx.repo("other").is_err());
        assert!(ctx.branch_ok("session/3cfe68e0/work").is_ok());
        assert!(ctx.branch_ok("session/other/work").is_err());
        assert!(ctx.branch_ok("main").is_err());
        assert!(ctx.branch_ok("session/3cfe68e0/../main").is_err());
    }
}
