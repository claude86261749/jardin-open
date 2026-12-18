//! What the store needs to know about code sessions, which are another crate's.

/// Code sessions, as the repository and pull request routes see them. The code-session crate
/// implements it and registers it with [`crate::GitStore::link_sessions`] once it exists (it is
/// built after the store, which it uses). Both are called from request handlers: keep them
/// short (reading a list, writing a small status file).
pub trait SessionLink: Send + Sync + 'static {
    /// The ids of the running sessions that have `repo` checked out: it can't be deleted then.
    fn running_sessions_using(&self, repo: &str) -> Vec<String>;

    /// One of `session`'s pull requests changed here (merged, closed, reopened, a merge
    /// request declined), so the session can update what its agent sees (`pr status`).
    fn pull_request_changed(&self, session: &str);
}
