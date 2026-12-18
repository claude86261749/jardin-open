//! Names users give things that also become folder names: repositories and projects.

use std::sync::LazyLock;

use regex::Regex;

use crate::ApiError;

/// A repository's or a project's name: letters, digits, `.`, `_` and `-`, up to 64, starting
/// with a letter or digit (so it is never an option to git, never hidden, never `..`).
pub static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$").unwrap());

pub fn check_name(kind: &str, name: &str) -> Result<(), ApiError> {
    if NAME.is_match(name) && !name.ends_with(".git") {
        Ok(())
    } else {
        Err(ApiError::bad_request(format!(
            "A {kind} name is letters, digits, '.', '_' and '-' (up to 64), starting with a letter or digit"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["demo", "a", "my-repo_1.2", "X"] {
            assert!(check_name("repository", ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-x",
            ".hidden",
            "a/b",
            "..",
            "a b",
            "x.git",
            &"a".repeat(65),
        ] {
            assert!(check_name("repository", bad).is_err(), "{bad}");
        }
    }
}
