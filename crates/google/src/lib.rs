//! Google sign-ins kept by the server, and short-lived access tokens made from them: for you
//! (Settings › Accounts › Google), and for pi's code sessions, which get Google Drive (Jardin's
//! tools) and Colab (Google's MCP server) with access tokens only.
//!
//! - **You connect a sign-in in the UI**: the token rclone prints or keeps for a Drive remote
//!   (or a whole remote, or another OAuth refresh token and its client). The server checks it with
//!   Google once and keeps it in its database ([`store`]); the API never shows it again.
//! - **The refresh token never leaves the server.** Access tokens are made from it when needed,
//!   kept in memory until they're about to expire, and handed out ([`Google`]).
//! - **A pi session asks over a socket of its own** ([`token_routes`], served by the code sessions' socket): mounted only in its sandbox,
//!   answering only for the services the session has on, closed when it stops. pi's extension
//!   (agents/pi_google.ts) keeps what it gets in memory; no token is ever written to a file the
//!   session can see.
//!
//! What a session is given, an access token, works for an hour from when it was made, for what
//! the sign-in's scopes allow; it can't be called back alone (revoking it at Google revokes the
//! whole sign-in). The scopes are shown with each sign-in, and a sign-in with Drive read-only
//! scope gets read-only tools.

pub mod broker;
mod google;
mod http;
pub mod oauth;
mod routes;
mod secret;
pub mod store;

#[cfg(test)]
mod tests;

pub use broker::{Grant, refuse, token_routes};
pub use google::{AccessToken, Endpoints, Google, MIN_VALID_SECS, Service, SigninInput, Use};
pub use oauth::DriveAccess;
pub use routes::routes;
pub use secret::Secret;
