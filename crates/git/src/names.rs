//! Names that reach git: repositories, branches, revisions.
//!
//! Everything a request or a session names is checked here before git sees it, so it is never
//! taken for an option (`--output=...`, `--upload-pack=...`) and never names something outside
//! `refs/heads/`. The calls themselves also put `--end-of-options` or `--` in front of such
//! values (see the store); this is the first of the two walls.

use std::sync::LazyLock;

use regex::Regex;

use crate::error::{GitError, Result, refuse};

/// Python's rule for the branches we make ourselves: a plain, portable subset of what git allows.
static NEW_BRANCH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._/-]{1,200}$").expect("valid regex"));

/// A repository's name (as everywhere: [`jardin_core::names::check_name`]).
pub fn check_name(name: &str) -> Result<&str> {
    jardin_core::names::check_name("repository", name).map_err(|e| GitError::Refused(e.detail))?;
    Ok(name)
}

/// Whether `name` is a repository's name, without saying why not.
pub fn is_name(name: &str) -> bool {
    check_name(name).is_ok()
}

/// A branch that already exists, or that someone names (to delete, push, merge from): what
/// `git check-ref-format --branch` accepts, and never starting with `-`.
pub fn check_branch(branch: &str) -> Result<&str> {
    if branch_ok(branch) {
        Ok(branch)
    } else {
        Err(unusable(branch))
    }
}

/// A branch we make (a new one, a session's): [`check_branch`], and only letters, digits,
/// `.`, `_`, `/` and `-`, up to 200, as the Python server allowed.
pub fn check_new_branch(branch: &str) -> Result<&str> {
    if NEW_BRANCH.is_match(branch) && branch_ok(branch) {
        Ok(branch)
    } else {
        Err(unusable(branch))
    }
}

fn unusable(branch: &str) -> GitError {
    GitError::Refused(format!("Not a usable branch name: {}", py_repr(branch)))
}

/// git's rules for a ref name (`git help check-ref-format`), for a branch under `refs/heads/`,
/// plus `--branch`'s own: no leading `-`, and not `HEAD`.
fn branch_ok(b: &str) -> bool {
    if b.is_empty() || b == "@" || b == "HEAD" || b.starts_with('-') {
        return false;
    }
    if b.starts_with('/')
        || b.ends_with('/')
        || b.ends_with('.')
        || b.contains("//")
        || b.contains("..")
        || b.contains("@{")
    {
        return false;
    }
    if b.chars().any(|c| {
        c.is_ascii_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        return false;
    }
    b.split('/')
        .all(|part| !part.starts_with('.') && !part.ends_with(".lock"))
}

/// A revision someone names (a branch, a tag, a commit, `main~2`): only refused when git could
/// take it for an option. git itself says whether it names a commit.
pub fn check_rev<'a>(rev: &'a str, repo: &str) -> Result<&'a str> {
    if rev.is_empty() || rev.starts_with('-') || rev.chars().any(|c| c.is_ascii_control()) {
        refuse!("{rev} isn't a branch or commit of {repo}");
    }
    Ok(rev)
}

/// A string as Python's `repr()` writes it, so the texts the UI shows stay the same.
pub fn py_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (0x7f..0xa0).contains(&(c as u32)) => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_as_git_takes_them() {
        for ok in [
            "main",
            "dev",
            "session/1a2b/work",
            "feature/ü",
            "a-b_c.d",
            "v1.2",
        ] {
            assert!(check_branch(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "--output=/tmp/x",
            "HEAD",
            "@",
            "a..b",
            "a//b",
            "/a",
            "a/",
            "a.",
            "a/.b",
            ".a",
            "a.lock",
            "a/b.lock/c",
            "a@{1}",
            "a b",
            "a~1",
            "a^",
            "a:b",
            "a?",
            "a*",
            "a[",
            "a\\b",
            "a\nb",
            "a\u{7f}",
        ] {
            assert!(check_branch(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn new_branches_are_plainer() {
        assert!(check_new_branch("session/s1/work").is_ok());
        assert!(check_new_branch("feature/ü").is_err());
        assert!(check_new_branch(&"a".repeat(201)).is_err());
        assert!(
            check_new_branch("-f").is_err(),
            "the Python rule let a leading '-' through"
        );
        let e = check_new_branch("a..b").unwrap_err().to_string();
        assert_eq!(e, "Not a usable branch name: 'a..b'");
    }

    #[test]
    fn revisions_never_options() {
        assert!(check_rev("main~2", "r").is_ok());
        assert!(check_rev("0123abcd", "r").is_ok());
        let e = check_rev("--output=/tmp/x", "r").unwrap_err().to_string();
        assert_eq!(e, "--output=/tmp/x isn't a branch or commit of r");
        assert!(check_rev("", "r").is_err());
    }

    #[test]
    fn repr_as_python() {
        assert_eq!(py_repr("demo"), "'demo'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_repr("a\nb\\"), "'a\\nb\\\\'");
        assert_eq!(py_repr("\u{1}"), "'\\x01'");
    }
}
