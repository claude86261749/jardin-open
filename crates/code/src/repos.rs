//! What code sessions need from the repositories (jardin-git), as a trait: sessions clone from
//! them, hand work back as bundles, and open or ask to merge pull requests.

use std::path::{Path, PathBuf};

use jardin_core::ApiResult;
use serde_json::Value;

pub trait Repos: Send + Sync + 'static {
    /// The bare repository's folder; an error naming it when there's no such repository.
    fn path(&self, name: &str) -> ApiResult<PathBuf>;
    fn default_branch(&self, name: &str) -> ApiResult<String>;
    /// Clones `name` at `base` into `dest` on a new branch `branch`, committing as the author
    /// given. Returns the base commit.
    fn clone_repo(
        &self,
        name: &str,
        dest: &Path,
        base: &str,
        branch: &str,
        author_name: &str,
        author_email: &str,
    ) -> ApiResult<String>;
    /// Takes `branch` from a bundle (a private copy the server made), only under
    /// `session/<sid>/`.
    fn import_session_branch(
        &self,
        name: &str,
        bundle: &Path,
        branch: &str,
        sid: &str,
    ) -> ApiResult<()>;
    fn open_pr(
        &self,
        name: &str,
        branch: &str,
        into: &str,
        title: &str,
        body: &str,
        session: &str,
    ) -> ApiResult<Value>;
    fn prs(&self) -> ApiResult<Vec<Value>>;
    /// Records that the agent asks to merge a pull request: a person merges it (or not).
    fn request_merge(&self, pr_id: i64, by: &str, asked: &str) -> ApiResult<Value>;
}

/// The real repositories.
impl Repos for jardin_git::GitStore {
    fn path(&self, name: &str) -> ApiResult<PathBuf> {
        Ok(jardin_git::GitStore::path(self, name)?)
    }
    fn default_branch(&self, name: &str) -> ApiResult<String> {
        let p = jardin_git::GitStore::path(self, name)?;
        Ok(jardin_git::GitStore::default_branch(self, &p)?)
    }
    fn clone_repo(
        &self,
        name: &str,
        dest: &Path,
        base: &str,
        branch: &str,
        author_name: &str,
        author_email: &str,
    ) -> ApiResult<String> {
        Ok(jardin_git::GitStore::clone_into(
            self,
            name,
            dest,
            base,
            branch,
            author_name,
            author_email,
        )?)
    }
    fn import_session_branch(
        &self,
        name: &str,
        bundle: &Path,
        branch: &str,
        sid: &str,
    ) -> ApiResult<()> {
        jardin_git::GitStore::import_session_branch(self, name, bundle, branch, sid)?;
        Ok(())
    }
    fn open_pr(
        &self,
        name: &str,
        branch: &str,
        into: &str,
        title: &str,
        body: &str,
        session: &str,
    ) -> ApiResult<Value> {
        Ok(jardin_git::GitStore::open_pr(
            self,
            name,
            branch,
            into,
            title,
            body,
            Some(session),
        )?)
    }
    fn prs(&self) -> ApiResult<Vec<Value>> {
        Ok(jardin_git::GitStore::prs(self)?)
    }
    fn request_merge(&self, pr_id: i64, by: &str, asked: &str) -> ApiResult<Value> {
        Ok(jardin_git::GitStore::request_merge(self, pr_id, by, asked)?)
    }
}
