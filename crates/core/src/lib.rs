//! The shared kernel of jardin: what every other crate builds on.
//!
//! - [`ApiError`]: errors as the HTTP API answers them (`{"detail": "..."}`, as FastAPI did, so the
//!   UI and the end-to-end tests see the same answers).
//! - [`ids`], [`time`], [`names`]: ids, the clock, and the names users give things.
//! - [`events::UiHub`]: changes pushed to every open UI tab (`/ws/ui`).
//! - [`files::FileSink`], [`functions::FunctionHost`]: the seams between the chat runner, the tools
//!   and the file store, so none of them depends on another's crate.
//! - [`config::ConfigSource`]: the runner settings, owned by the chat crate, read by others.
//! - [`paths::Paths`]: where data lives.

pub mod cgroup;
pub mod config;
pub mod error;
pub mod events;
pub mod files;
pub mod functions;
pub mod ids;
pub mod json;
pub mod names;
pub mod paths;
pub mod time;

pub use error::{ApiError, ApiResult};
pub use serde_json::{Value as Json, json};
