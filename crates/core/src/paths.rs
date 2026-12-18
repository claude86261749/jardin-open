//! Where things live.

use std::path::PathBuf;

/// The folders the server uses. `JARDIN_DATA` moves the data folder (default
/// `$XDG_DATA_HOME/jardin/server`), `JARDIN_TOOLS` the user's tool files (default `<data>/tools`).
#[derive(Debug, Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub tools: PathBuf,
}

impl Paths {
    pub fn from_env() -> Self {
        let data = std::env::var_os("JARDIN_DATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let base = std::env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
                            .join(".local/share")
                    });
                base.join("jardin").join("server")
            });
        let tools = std::env::var_os("JARDIN_TOOLS")
            .map(PathBuf::from)
            .unwrap_or_else(|| data.join("tools"));
        Self { data, tools }
    }

    pub fn at(data: impl Into<PathBuf>) -> Self {
        let data = data.into();
        Self {
            tools: data.join("tools"),
            data,
        }
    }
}
