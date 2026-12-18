//! Repositories, branches and pull requests: our own, on plain git, nothing hosted.
//!
//! - **Repositories** are bare git repositories at `<data>/git/<name>.git` ([`GitStore`]); you
//!   make one, import a folder of yours or a bundle, branch, and push to or pull from a remote of
//!   yours with your own git ([`UserGit`]).
//! - **Pull requests** are rows of the database, between two branches of one repository
//!   ([`pulls`]). Merges are computed without a working copy and never forced.
//! - **Code sessions** never reach these repositories: they work in clones of their own and
//!   hand their branch back as a bundle, which is checked and fetched only into the session's
//!   own `session/<id>/...` branches ([`sessions`]).
//! - **Only a person merges.** An agent asks ([`GitStore::request_merge`]); the person's click
//!   merges ([`GitStore::merge`]) or declines.
//!
//! git runs without system or global configuration and without hooks ([`ServerGit`]), and
//! every name or revision that comes from a request or a session is checked ([`names`]) and
//! passed after `--end-of-options` or `--`, so it is never taken for an option.
//!
//! [`routes`] is the HTTP API over it, as the Python server answered it.

mod command;
mod error;
mod exec;
mod link;
mod model;
pub mod names;
pub mod pulls;
mod routes;
mod schema;
pub mod sessions;
mod store;

pub use command::{ServerGit, UserGit};
pub use error::{GitError, Result};
pub use link::SessionLink;
pub use model::{
    Branch, Commit, MergeRequest, Mergeable, PrState, PullRequest, RemoteResult, Repo, RepoDetail,
};
pub use routes::routes;
pub use schema::migrate;
pub use store::{GitStore, RemoteAction};
