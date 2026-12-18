//! What Colab needs of the Firefox extension's connection, so tests can stand in for it.

use jardin_bridge::{Bridge, BridgeError};
use serde_json::Value;

/// The extension, as Colab uses it: `open`, `get`, `load`, `close` a tab, and `colab_read`,
/// `colab_end` in a Colab tab (the extension's `colab.js`).
#[async_trait::async_trait]
pub trait ColabBridge: Send + Sync {
    async fn command(
        &self,
        action: &str,
        args: Value,
        tab_id: Option<i64>,
        timeout: f64,
    ) -> Result<Value, BridgeError>;
    fn connected(&self) -> bool;
}

#[async_trait::async_trait]
impl ColabBridge for Bridge {
    async fn command(
        &self,
        action: &str,
        args: Value,
        tab_id: Option<i64>,
        timeout: f64,
    ) -> Result<Value, BridgeError> {
        Bridge::command(self, action, args, tab_id, timeout).await
    }

    fn connected(&self) -> bool {
        Bridge::connected(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_real_bridge_through_the_trait() {
        let b: std::sync::Arc<dyn ColabBridge> = std::sync::Arc::new(Bridge::new());
        assert!(!b.connected());
        let e = b
            .command("get", Value::Null, Some(1), 1.0)
            .await
            .unwrap_err();
        assert_eq!(e.kind, "offline");
    }
}
