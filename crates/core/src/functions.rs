//! The seam between the chat runner and the tools that answer the model's function calls.

use std::time::Duration;

use serde_json::Value;

/// What the runner needs from the function system (implemented by `jardin-tools`).
#[async_trait::async_trait]
pub trait FunctionHost: Send + Sync + 'static {
    /// Declarations for the functions named (as AI Studio wants them), and the names that
    /// aren't available (unknown or turned off).
    fn declarations(&self, names: &[String]) -> (Vec<Value>, Vec<String>);

    /// Runs one call and returns its record:
    /// `{"name", "args", "response", "error", "files", "ms"}` (as the old server's `call()`).
    async fn call(&self, name: &str, args: Value, timeout: Duration, chat_id: &str) -> Value;

    /// Every toolset with its functions, settings and status, as `GET /api/tools` answers
    /// (also part of `/api/bootstrap`).
    fn public(&self) -> Value;

    /// A chat was deleted: its browser session and workspace go.
    async fn forget_chat(&self, chat_id: &str);
}
