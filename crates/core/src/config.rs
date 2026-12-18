//! The runner settings (Settings › Runner and Settings › Code), which more than one crate reads.

use serde_json::Value;

/// The current runner settings: the stored `runner` value merged over the defaults
/// (`code_max_running`, `code_colab_credentials`, `colab_poll_min`, `colab_account`, ...).
/// Implemented by the chat crate, which owns the defaults; read by code sessions and Colab.
pub trait ConfigSource: Send + Sync + 'static {
    fn config(&self) -> Value;
}

/// Fixed settings, for tests.
pub struct StaticConfig(pub Value);

impl ConfigSource for StaticConfig {
    fn config(&self) -> Value {
        self.0.clone()
    }
}
