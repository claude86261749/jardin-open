//! GitHub, as Jardin keeps it: one OAuth App of yours, the account you connected with it, and
//! what a code session does with it.
//!
//! - **The sign-in stays on the server** (`github_account` in `state.db`, in the data folder,
//!   and the OAuth App's client secret in `github_config`). The API never shows a secret.
//! - **You connect in Settings › Code › GitHub**: paste the Client ID and Client secret of a
//!   GitHub OAuth App (callback URL: this app's `api/github/callback`), press Connect, and
//!   approve in the browser window that opens. Jardin exchanges the code for a token itself
//!   ([`Github::callback`]).
//! - **Enable GitHub only in trusted sessions.** The socket (`session`) checks the requested
//!   repository, then hands git the OAuth token itself. GitHub does not narrow its scope to
//!   that repository. `pr` uses server-side API calls for the session's pull requests.
//! - **Repositories are ordinary clones whose origin is GitHub** ([`git`]): a session's branch
//!   is `session/<id>/...`; the server pushes nothing itself, the sandbox does with the
//!   credential it was lent.

pub mod git;
mod github;
mod routes;
mod session;
mod store;

pub use github::{Endpoints, Github};
pub use routes::routes;
pub use session::{Grant as SessionGrant, RepoGrant, session_routes};
