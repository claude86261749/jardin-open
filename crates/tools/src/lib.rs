//! Function calling: the functions the model can call, answered on this computer.
//!
//! When a chat has Function calling on and server functions ticked, the runner declares them in
//! AI Studio and answers every call the model makes by running it here ([`Tools::call`]) and
//! typing the result back as the function response.
//!
//! Functions come in toolsets ([`Toolset`]):
//!
//! - **Built in**: [`browser`], a Chromium the model drives (one private session per chat),
//!   and [`shell`], a bubblewrap sandbox with limits (one workspace per chat). Their settings
//!   live in `<data>/tools.json` with the list of functions that are turned off.
//! - **The user's tool files** ([`userfiles`]): plain Python files in the tools folder. Every
//!   top-level function becomes one; its declaration comes from the signature and docstring.
//!   They run in a Python helper (`python/host.py`) **with the user's own permissions, outside
//!   any sandbox**: they are the user's code, as they always were. Only give a chat functions
//!   you'd let the model call with arguments of its choosing.
//!
//! [`routes`] serves the Tools tab (`/api/tools*`); the chat runner uses the registry through
//! [`jardin_core::functions::FunctionHost`].
//!
//! Wire formats (`GET /api/tools`, call records, `tools.json`, tool files) are those of the
//! Python server this replaces, so the UI, the end-to-end tests and existing data folders work
//! unchanged.

pub mod browser;
pub mod config;
pub mod declarations;
pub(crate) mod env;
pub mod pyfmt;
pub mod registry;
pub mod routes;
pub mod shell;
pub mod toolset;
pub mod userfiles;

pub use declarations::merge_declarations;
pub use registry::{NEW_FILE, Saved, Tools};
pub use routes::routes;
pub use toolset::{FunctionSpec, Settings, Status, ToolCtx, ToolError, Toolset};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod testutil;
