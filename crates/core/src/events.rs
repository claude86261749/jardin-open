//! Changes pushed to every open UI tab.

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::broadcast;

/// The `/ws/ui` hub: every crate that changes something the UI shows sends it here, as the
/// JSON message the UI expects (`{"type": "chat", ...}`, `{"type": "code", ...}`, ...).
/// A slow tab misses messages rather than slowing the server down (it reloads on lag).
#[derive(Clone)]
pub struct UiHub {
    tx: broadcast::Sender<Arc<Value>>,
}

impl Default for UiHub {
    fn default() -> Self {
        Self::new()
    }
}

impl UiHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self { tx }
    }

    pub fn send(&self, msg: Value) {
        let _ = self.tx.send(Arc::new(msg));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Value>> {
        self.tx.subscribe()
    }

    pub fn clients(&self) -> usize {
        self.tx.receiver_count()
    }
}
