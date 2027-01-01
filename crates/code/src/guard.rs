//! A code session's guard, as code sessions use it (jardin-guard does the work): the agy
//! sandbox's only way out, in this process, on the session's own Unix socket.

use std::path::{Path, PathBuf};

use serde_json::Value;

pub struct GuardSession {
    handle: jardin_guard::GuardHandle,
}

impl GuardSession {
    /// Starts the guard of a session folder (or the sign-in terminal's): it listens on
    /// `<folder>/guard/guard.sock`, logs to `<folder>/guard/`, and applies the policy of the agy
    /// build that was verified (`agy_sha256`), or the newest policy.
    pub async fn start(
        folder: &Path,
        ca_dir: &Path,
        colab: bool,
        drive: bool,
        signin: bool,
        agy_sha256: Option<&str>,
    ) -> anyhow::Result<Self> {
        let dir = folder.join("guard");
        std::fs::create_dir_all(&dir)?;
        let mut cfg = jardin_guard::GuardConfig::new(
            dir.clone(),
            dir.join("guard.sock"),
            ca_dir.to_path_buf(),
        );
        cfg.colab = colab;
        cfg.drive = drive;
        cfg.signin = signin;
        cfg.policy = agy_sha256.and_then(jardin_guard::policy::for_sha256);
        let handle = jardin_guard::Guard::start(cfg).await?;
        Ok(Self { handle })
    }

    /// What its telemetry check says, and a violation if there was one (as guard-state.json).
    pub fn summary(&self) -> Value {
        serde_json::to_value(&*self.handle.summary().borrow()).unwrap_or(Value::Null)
    }

    pub fn ca_cert(&self) -> PathBuf {
        self.handle.ca_cert_path()
    }

    pub async fn stop(self) {
        self.handle.stop().await;
    }
}

/// The agy version the guard's rules were checked against, for a binary's sha256.
pub fn verified_version(sha256: &str) -> Option<String> {
    jardin_guard::verified_version(sha256).map(str::to_owned)
}
