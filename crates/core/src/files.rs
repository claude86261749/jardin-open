//! The seam between whoever makes a file (a tool, a batch, an answer) and the file store.

use serde_json::Value;

/// Where files go: the chat crate's file store implements it; tools get it as `_ctx.attach`.
pub trait FileSink: Send + Sync + 'static {
    /// Stores `data` and returns the file's public record
    /// (`{"id", "name", "type", "size", "origin", "created", "used", "forgotten"}`).
    fn add(&self, name: &str, mime: &str, data: &[u8], origin: &str) -> anyhow::Result<Value>;
}
