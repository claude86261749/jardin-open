//! Colab: your compute units and the runtimes you have, read through the Firefox extension as
//! your signed-in Colab page reads them (the extension's `colab.js`). No credential of our own:
//! the account is the one in Settings › Code (`colab_account`, an email), so with several Google
//! accounts signed in to Firefox it's always the same one, and the page's account is checked
//! against it.
//!
//! The endpoints are the ones Colab's own page uses, with `?authuser=N`, the account's number
//! among those signed in to Google. Colab doesn't take an email there (it opens the first
//! account instead), so the number is found once by the account each page shows, kept, and
//! checked again on every read:
//!
//! ```text
//! GET  /tun/m/ccu-info        {"currentBalance", "consumptionRateHourly", "eligibleGpus", ...}
//! GET  /tun/m/assignments     {"assignments": [{"endpoint", "variant", "accelerator", "machineShape"}]}
//! GET  /tun/m/unassign/<ep>   {"token"}, then POST with it in X-Goog-Colab-Token: ends it
//! ```
//!
//! - [`Colab`]: the checks, the tab, the poll loop, ending a runtime ([`colab`]).
//! - [`history`]: what is kept (90 days), and the units each runtime used.
//! - [`ColabBridge`]: the extension, as Colab needs it (a stand-in in tests).
//! - [`routes`]: `GET /api/colab`, `POST /api/colab/refresh`,
//!   `POST /api/colab/runtimes/{endpoint}/stop`.
//!
//! Nothing depends on code sessions: every runtime on the account counts.

mod bridge;
pub mod colab;
pub mod history;
mod model;
mod routes;
mod url;

#[cfg(test)]
mod tests;

pub use bridge::ColabBridge;
pub use colab::{Colab, DEFAULT_URL, WindowFn};
pub use model::{
    ColabError, ColabState, DayUse, ErrorKind, Info, Runtime, RuntimeRow, Used, parse,
};
pub use routes::routes;
