//! Chats on AI Studio and the Gemini app: the store, the runner, batches, skills and their HTTP
//! routes.
//!
//! You write in this app; the Firefox extension types it into a site's chat page in a tab and
//! the answer comes back here. Everything lives on this computer: the chats, their messages and
//! files ([`store`]), so a restart, a dropped extension or a reloaded tab never loses one.
//!
//! - [`runner`] runs queued answers through a pool of site tabs, one at a time, retrying what
//!   fails, replaying a chat into a fresh Temporary chat when its tab is gone, and answering the
//!   model's function calls through `jardin_core::functions::FunctionHost`.
//! - [`provider`]: the sites, one [`provider::Provider`] each (AI Studio, the Gemini app).
//! - [`limits`], [`accounts`], [`settings`]: failures and usage limits, Google accounts,
//!   Settings › Runner.
//! - [`house`], [`skills`], [`declarations`]: what a conversation is told besides your words.
//! - [`batch`]: `aistudio-batch/1` archives, imported and exported.
//! - [`api`]: the HTTP routes; [`ui`]: what is pushed to the open UI tabs.
//! - [`app::ChatApp`] puts it together for the server.
//!
//! ## Wiring it into the server
//!
//! ```ignore
//! let files = jardin_chat::file_sink(db.clone(), &paths)?;          // for the tools (`_ctx.attach`)
//! let config = jardin_chat::runner_config(db.clone(), &paths)?;     // for tools, code, Colab
//! let functions = /* jardin_tools, given `files` and `config` */;
//! let chat = jardin_chat::ChatApp::new(db, paths, hub, bridge.clone(), functions)?;
//! let router = jardin_chat::routes(chat.clone());   // merge into the server's router
//! tokio::spawn(chat.clone().run());                  // the queue, and the extension's events
//! // /ws/ui: send chat.status_message() first to a tab that connects.
//! // /ws/bridge: after the server's pairing check, bridge.serve(socket).
//! ```
//!
//! ## Human-driven only
//!
//! The runner only ever acts for a message you sent (or a batch you started): it types what you
//! wrote, runs the functions the model called from the page (only those your chat declared, with
//! the arguments the page shows), and never clicks anything in an answer's action bar (no
//! feedback, which would send the conversation to reviewers). It retries and replays what you
//! asked for; it never starts a conversation of its own.

pub mod accounts;
pub mod api;
pub mod app;
pub mod batch;
pub mod declarations;
pub mod extension;
pub mod house;
pub mod limits;
pub mod page_config;
pub mod provider;
pub mod runner;
pub mod settings;
pub use jardin_skills as skills;
pub mod store;
pub mod tasks;
pub mod ui;
pub mod util;

#[cfg(test)]
mod testing;

pub use api::routes;
pub use app::{ChatApp, file_sink, runner_config};
