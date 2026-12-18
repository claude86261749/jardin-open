//! A code session's egress guard: the only way out of an agy sandbox, keeping telemetry off.
//!
//! A code session runs agy (the Antigravity CLI) in a sandbox with no network of its own. The
//! guard is its way out: an HTTP(S) proxy on a Unix socket bind-mounted into the sandbox. Its
//! point is that agy's telemetry stays off, or the session doesn't run:
//!
//! - uploads (Clearcut) and reporting calls never leave;
//! - nothing that carries what you or the agent write leaves until agy's own check of your
//!   account (fetchUserInfo) says telemetry is off;
//! - an answer saying it's on, or one the guard can't read, stops the session;
//! - switching it on in agy's /config is refused;
//! - unknown Google endpoints are refused;
//! - the agent's own tool traffic goes out, but never to this computer or the local network.
//!
//! It never changes a request and never makes one of its own: it forwards a request unchanged,
//! or answers it itself.
//!
//! - [`policy`]: the decisions, pure and testable without a network, from a reviewed policy
//!   file per agy build (`crates/guard/policies/`). The server runs only an agy whose sha256 a
//!   policy lists ([`verified_version`]).
//! - [`proxy`]: the proxy itself, one per session, in the server's runtime ([`Guard::start`]).

pub mod policy;
pub mod proxy;

pub use policy::{
    Body, Counts, Decision, GuardState, Kind, Policy, Summary, Verdict, agy_verified, method_of,
    verified_version,
};
pub use proxy::{BODY_CAP, Guard, GuardConfig, GuardHandle};
