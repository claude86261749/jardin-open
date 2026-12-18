//! Settings from the environment: `JARDIN_<NAME>`, or the Python server's `AS_PLUGIN_<NAME>`
//! (the Nix shell of the old server still sets those, so both work).

use std::path::PathBuf;

/// `JARDIN_<name>`, else `AS_PLUGIN_<name>`; empty counts as unset.
pub fn var(name: &str) -> Option<String> {
    [format!("JARDIN_{name}"), format!("AS_PLUGIN_{name}")]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

pub fn path(name: &str) -> Option<PathBuf> {
    var(name).map(PathBuf::from)
}

/// A program: `$JARDIN_<NAME>` (or `$AS_PLUGIN_<NAME>`), else `name` on PATH.
pub fn program(name: &str) -> Option<PathBuf> {
    path(&name.to_ascii_uppercase()).or_else(|| which::which(name).ok())
}
