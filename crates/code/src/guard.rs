//! A code session's guard, as code sessions use it (jardin-guard does the work).
//!
//! PLACEHOLDER until jardin-guard's proxy lands: start() refuses, so no agy session runs
//! without its guard.

use std::path::{Path, PathBuf};

use serde_json::Value;

pub struct GuardSession {
    ca: PathBuf,
}

impl GuardSession {
    pub async fn start(_folder: &Path, ca_dir: &Path, _colab: bool, _signin: bool) -> anyhow::Result<Self> {
        let _ = ca_dir;
        anyhow::bail!("the guard isn't built into this server yet")
    }
    pub fn summary(&self) -> Value {
        Value::Null
    }
    pub fn ca_cert(&self) -> PathBuf {
        self.ca.clone()
    }
    pub async fn stop(self) {}
}

pub fn verified_version(_sha256: &str) -> Option<String> {
    None
}
