//! What code sessions need from the repositories, as a trait.
//!
//! A repository is an ordinary git clone in the project's folder whose `origin` is GitHub.
//! A session gets a clone of its own, on a branch of its own (`session/<id>/...`), with the same
//! origin; it pushes that branch to GitHub and opens pull requests through the session's Jardin
//! socket (jardin-github), which holds the GitHub connection on this server.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use jardin_core::{ApiError, ApiResult};

use jardin_github::Github;

/// What a project folder's GitHub clone says about itself.
#[derive(Debug, Clone)]
pub struct RepoInfo {
    pub default_branch: String,
    /// `owner/repo`.
    pub slug: String,
}

/// What cloning a repository for a session came to.
#[derive(Debug, Clone)]
pub struct Cloned {
    pub base_sha: String,
    pub slug: String,
}

pub trait Repos: Send + Sync + 'static {
    /// Checks `name` is a GitHub clone in `project_dir`: its default branch and GitHub slug.
    fn info(&self, name: &str, project_dir: &Path) -> ApiResult<RepoInfo>;

    /// Clones `name` from `project_dir` into `dest` on a new branch `branch` at `base` (empty:
    /// the default branch), with `origin` set to the GitHub URL; returns its base commit and slug.
    fn clone_repo(
        &self,
        name: &str,
        project_dir: &Path,
        dest: &Path,
        base: &str,
        branch: &str,
        author_name: &str,
        author_email: &str,
    ) -> ApiResult<Cloned>;
}

/// The real repositories: clones in project folders, fetched with the connected GitHub account
/// when it is connected, then cloned locally.
pub struct GithubRepos {
    github: Arc<Github>,
}

impl GithubRepos {
    pub fn new(github: Arc<Github>) -> Self {
        Self { github }
    }
}

fn project_repo(name: &str, project_dir: &Path) -> ApiResult<PathBuf> {
    jardin_core::names::check_name("repository", name)?;
    let dir = project_dir.join(name);
    if !dir.join(".git").exists() {
        return Err(ApiError::bad_request(format!(
            "No repository {name} in the project folder ({}): clone it there from GitHub first",
            project_dir.display()
        )));
    }
    Ok(dir)
}

impl Repos for GithubRepos {
    fn info(&self, name: &str, project_dir: &Path) -> ApiResult<RepoInfo> {
        let dir = project_repo(name, project_dir)?;
        let origin = jardin_github::git::repo_origin(&dir).ok_or_else(|| {
            ApiError::bad_request(format!(
                "{name} in the project folder isn't a GitHub clone: its origin must be https://github.com/owner/repo.git"
            ))
        })?;
        let slug = jardin_github::git::parse_github(&origin)
            .ok_or_else(|| ApiError::bad_request(format!("{name}: its origin isn't a GitHub URL")))?;
        let default_branch = jardin_github::git::current_branch(&dir).unwrap_or_else(|| "main".into());
        Ok(RepoInfo {
            default_branch,
            slug,
        })
    }

    fn clone_repo(
        &self,
        name: &str,
        project_dir: &Path,
        dest: &Path,
        base: &str,
        branch: &str,
        author_name: &str,
        author_email: &str,
    ) -> ApiResult<Cloned> {
        let dir = project_repo(name, project_dir)?;
        let info = self.info(name, project_dir)?;
        // The session's credential helper supports GitHub HTTPS, even when the
        // project was originally cloned over SSH.
        let origin = jardin_github::git::github_url(&info.slug);
        // Bring the project's clone up to date from GitHub when it can (offline, the copy it
        // has is what the session starts from).
        if let Some(token) = self.github.token_opt()
            && let Err(e) = jardin_github::git::fetch_origin(&dir, Some(&token))
        {
            tracing::warn!(repo = name, error = %e.detail, "couldn't fetch origin; cloning the project's copy as it is");
        }
        let base = if base.is_empty() {
            info.default_branch
        } else {
            base.to_string()
        };
        let sha = jardin_github::git::clone_into(
            &dir,
            &origin,
            dest,
            &base,
            branch,
            author_name,
            author_email,
        )?;
        Ok(Cloned {
            base_sha: sha,
            slug: info.slug,
        })
    }
}
