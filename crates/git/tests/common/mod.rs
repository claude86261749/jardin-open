//! What the git store's tests share: a store in a temporary folder, the server's git for setting
//! things up, and a check list that reports every check by name (as the Python tests did).

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use jardin_git::{GitError, GitStore, ServerGit};
use jardin_store::Db;

pub fn store(data: &Path) -> GitStore {
    GitStore::new(data, Db::open(&data.join("state.db")).unwrap()).unwrap()
}

/// The server's own git, as the store runs it (no configuration of yours, a fixed author).
pub fn git(cwd: &Path, args: &[&str]) -> String {
    ServerGit::from_process_env()
        .run_in(cwd, args)
        .unwrap_or_else(|e| panic!("git {args:?} in {}: {e}", cwd.display()))
}

pub fn try_git(cwd: &Path, args: &[&str]) -> Result<String, GitError> {
    ServerGit::from_process_env().run_in(cwd, args)
}

pub fn commit(work: &Path, path: &str, content: &str, msg: &str) {
    let f = work.join(path);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, content).unwrap();
    git(work, &["add", "-A"]);
    git(work, &["commit", "-q", "-m", msg]);
}

/// A branch's commit, or "" when there's no such branch.
pub fn tip(repo: &Path, branch: &str) -> String {
    try_git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .unwrap_or_default()
}

pub fn bundle(work: &Path, out: &Path, refs: &[&str]) {
    let mut args = vec!["bundle", "create", "-q", out.to_str().unwrap()];
    args.extend_from_slice(refs);
    git(work, &args);
}

/// Checks by name: all are run and reported, then the test fails if any did.
#[derive(Default)]
pub struct Checks {
    passed: usize,
    failed: Vec<String>,
}

impl Checks {
    pub fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Debug) {
        if ok {
            self.passed += 1;
            println!("PASS {name}");
        } else {
            println!("FAIL {name}: {detail:?}");
            self.failed.push(name.to_string());
        }
    }

    /// `r` must be a refusal whose text has `text` in it (any case).
    pub fn raises<T: std::fmt::Debug>(&mut self, name: &str, r: Result<T, GitError>, text: &str) {
        match r {
            Ok(v) => self.check(name, false, format!("no error: {v:?}")),
            Err(e) => {
                let msg = e.to_string();
                self.check(name, msg.to_lowercase().contains(&text.to_lowercase()), msg)
            }
        }
    }

    pub fn finish(self, expected: usize) {
        println!("{} passed, {} failed", self.passed, self.failed.len());
        assert!(self.failed.is_empty(), "failed: {:?}", self.failed);
        assert_eq!(self.passed, expected, "every check ran");
    }
}

pub fn tmp() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    (d, p)
}
