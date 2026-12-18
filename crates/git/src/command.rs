//! The two gits: the server's own, and yours.
//!
//! - [`ServerGit`] does all the store's own work. It runs with no system or global
//!   configuration, no hooks (`core.hooksPath=/dev/null`), no file-system monitor, no terminal
//!   prompts, a HOME of its own, and a fixed author, so nothing in your configuration changes
//!   what it does. It runs only in repositories the server made, and in a session's clone while
//!   making it, before the agent has it: never in a folder an agent could have changed, whose
//!   own `.git/config` could name commands to run (filters, `core.fsmonitor`, an ssh command).
//! - [`UserGit`] pushes and pulls with your remote, as in your terminal: your own git binary
//!   (not the server's, which a Nix build puts first on PATH), your environment, configuration,
//!   credential helpers and ssh keys. It is only ever run with refspecs we build ourselves, never
//!   forced (no `+`).

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::error::{GitError, Result};
use crate::exec::{self, Output, RunError};

/// Who the server's own commits are by (the first commit, imports, merge commits).
const AUTHOR_NAME: &str = "Jardin";
const AUTHOR_EMAIL: &str = "jardin@localhost";

/// How long the server's own git may take for one command.
const SERVER_LIMIT: Duration = Duration::from_secs(120);
/// How long a push or a pull may take (a sign-in may be waited for).
const REMOTE_LIMIT: Duration = Duration::from_secs(300);

/// The server's own git (see the module docs).
#[derive(Debug, Clone)]
pub struct ServerGit {
    program: OsString,
    /// The whole environment it runs with: nothing else is inherited.
    env: Vec<(OsString, OsString)>,
}

impl ServerGit {
    /// `git` from PATH, with the process's PATH and locale only.
    pub fn from_process_env() -> Self {
        let keep = ["PATH", "LANG", "LC_ALL", "TZ"];
        let inherited = keep
            .iter()
            .filter_map(|k| std::env::var_os(k).map(|v| (OsString::from(k), v)));
        Self::new("git", inherited.collect())
    }

    /// `program` with `base` (PATH, locale) as all it inherits.
    pub fn new(program: impl Into<OsString>, base: Vec<(OsString, OsString)>) -> Self {
        let mut env = base;
        let fixed = [
            ("GIT_CONFIG_NOSYSTEM", OsString::from("1")),
            ("GIT_CONFIG_GLOBAL", OsString::from("/dev/null")),
            ("GIT_TERMINAL_PROMPT", OsString::from("0")),
            ("HOME", std::env::temp_dir().into_os_string()),
            ("GIT_AUTHOR_NAME", AUTHOR_NAME.into()),
            ("GIT_AUTHOR_EMAIL", AUTHOR_EMAIL.into()),
            ("GIT_COMMITTER_NAME", AUTHOR_NAME.into()),
            ("GIT_COMMITTER_EMAIL", AUTHOR_EMAIL.into()),
        ];
        env.extend(fixed.into_iter().map(|(k, v)| (OsString::from(k), v)));
        Self {
            program: program.into(),
            env,
        }
    }

    /// Runs `git <args>` in `cwd` as the store does, and returns what it printed, trimmed.
    pub fn run_in<S: AsRef<OsStr>>(&self, cwd: &Path, args: &[S]) -> Result<String> {
        self.at(cwd).args(args).text()
    }

    /// A git command run in `cwd` (a repository, or a working folder).
    pub(crate) fn at(&self, cwd: &Path) -> Call<'_> {
        Call {
            git: self,
            cwd: Some(cwd.to_path_buf()),
            args: Vec::new(),
            input: Vec::new(),
            env: Vec::new(),
        }
    }

    /// A git command run where the server runs (for `init`, `clone`).
    pub(crate) fn here(&self) -> Call<'_> {
        Call {
            git: self,
            cwd: None,
            args: Vec::new(),
            input: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// One command of the server's own git, built up and then run.
pub(crate) struct Call<'a> {
    git: &'a ServerGit,
    cwd: Option<PathBuf>,
    args: Vec<OsString>,
    input: Vec<u8>,
    env: Vec<(OsString, OsString)>,
}

impl Call<'_> {
    pub fn arg(mut self, a: impl AsRef<OsStr>) -> Self {
        self.args.push(a.as_ref().to_os_string());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|a| a.as_ref().to_os_string()));
        self
    }

    pub fn input(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.input = data.into();
        self
    }

    pub fn env(mut self, k: &str, v: impl AsRef<OsStr>) -> Self {
        self.env.push((k.into(), v.as_ref().to_os_string()));
        self
    }

    /// Runs it, whatever its exit status.
    pub fn run(self) -> Result<Output> {
        let sub = self
            .args
            .first()
            .map(|a| a.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut cmd = Command::new(&self.git.program);
        cmd.env_clear()
            .envs(self.git.env.iter().map(|(k, v)| (k, v)))
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(&self.args);
        if let Some(cwd) = &self.cwd {
            cmd.current_dir(cwd);
        }
        match exec::run(cmd, &self.input, SERVER_LIMIT) {
            Ok(out) => Ok(out),
            Err(RunError::Timeout) => Err(GitError::Refused(format!(
                "git {sub} took more than 2 minutes"
            ))),
            Err(RunError::Spawn(e)) => {
                Err(GitError::Internal(anyhow::anyhow!("can't run git: {e}")))
            }
        }
    }

    /// Runs it; a failure is an error with git's own words.
    pub fn ok(self) -> Result<Output> {
        let sub = self
            .args
            .first()
            .map(|a| a.to_string_lossy().into_owned())
            .unwrap_or_default();
        let out = self.run()?;
        if out.success() {
            return Ok(out);
        }
        let said = if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        };
        let text = tail(String::from_utf8_lossy(said).trim(), 1500);
        Err(GitError::Refused(if text.is_empty() {
            format!("git {sub} failed")
        } else {
            text
        }))
    }

    /// Runs it and returns what it printed, trimmed; a failure is an error.
    pub fn text(self) -> Result<String> {
        let out = self.ok()?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

/// The last `n` characters of `s`.
pub(crate) fn tail(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

/// Your own git, for your remote (see the module docs).
#[derive(Debug, Clone)]
pub struct UserGit {
    program: PathBuf,
    /// Added on top of the server's environment (tests use it for a HOME of their own).
    env: Vec<(OsString, OsString)>,
}

/// Variables that would point your git at our repository's internals instead of the one asked.
const NOT_PASSED: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
];

impl UserGit {
    /// `JARDIN_GIT`, else the first git on PATH that isn't from the Nix store (the server's own,
    /// which `nix run` puts first), else any git on PATH, else `git`.
    pub fn discover() -> Self {
        Self::find(std::env::var_os("JARDIN_GIT"), std::env::var_os("PATH"))
    }

    /// [`UserGit::discover`], from the values given.
    pub fn find(jardin_git: Option<OsString>, path: Option<OsString>) -> Self {
        if let Some(g) = jardin_git.filter(|g| !g.is_empty()) {
            return Self::at(PathBuf::from(g));
        }
        let dirs: Vec<PathBuf> = path
            .as_deref()
            .map(|p| std::env::split_paths(p).collect())
            .unwrap_or_default();
        let candidates = || {
            dirs.iter()
                .filter(|d| !d.as_os_str().is_empty())
                .map(|d| d.join("git"))
                .filter(|g| executable(g))
        };
        let program = candidates()
            .find(|g| !g.starts_with("/nix/store/"))
            .or_else(|| candidates().next())
            .unwrap_or_else(|| PathBuf::from("git"));
        Self::at(program)
    }

    pub fn at(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            env: Vec::new(),
        }
    }

    /// Also sets `k` for this git (on top of the server's environment).
    pub fn with_env(mut self, k: impl Into<OsString>, v: impl Into<OsString>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// `git -C <repo> push|fetch origin <refspecs>`, with your environment, for at most 5 minutes.
    pub(crate) fn remote(
        &self,
        repo: &Path,
        verb: &str,
        action: &str,
        refspecs: &[String],
    ) -> Result<String> {
        let mut cmd = Command::new(&self.program);
        cmd.arg("-C")
            .arg(repo)
            .arg(verb)
            .arg("origin")
            .args(refspecs);
        for k in NOT_PASSED {
            cmd.env_remove(k);
        }
        cmd.envs(self.env.iter().map(|(k, v)| (k, v)));
        let out = match exec::run(cmd, b"", REMOTE_LIMIT) {
            Ok(out) => out,
            Err(RunError::Timeout) => {
                return Err(GitError::Refused(format!(
                    "git {action} took more than 5 minutes (waiting for a sign-in?)"
                )));
            }
            Err(RunError::Spawn(e)) => {
                return Err(GitError::Refused(format!(
                    "Can't run {}: {e}",
                    self.program.display()
                )));
            }
        };
        let ok = out.success();
        let mut all = out.stderr;
        all.extend_from_slice(&out.stdout);
        let text = tail(String::from_utf8_lossy(&all).trim(), 4000);
        if ok {
            Ok(text)
        } else {
            Err(GitError::Refused(if text.is_empty() {
                format!("git {action} failed")
            } else {
                text
            }))
        }
    }
}

fn executable(p: &Path) -> bool {
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn your_git_is_not_the_nix_one() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join("usr/bin");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(mine.join("git"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(mine.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
        // A git in the Nix store, first on PATH (as `nix run` puts it), if this machine has one.
        let nix = std::fs::read_dir("/nix/store")
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.path().join("bin"))
            .find(|bin| executable(&bin.join("git")));
        let first = nix
            .clone()
            .unwrap_or_else(|| PathBuf::from("/nix/store/none/bin"));
        let path = std::env::join_paths([first.as_path(), mine.as_path()]).unwrap();
        assert_eq!(
            UserGit::find(None, Some(path)).program(),
            mine.join("git"),
            "skips {first:?}"
        );
        if let Some(nix) = nix {
            // Only Nix's: that one, rather than none.
            let only = std::env::join_paths([nix.as_path()]).unwrap();
            assert_eq!(UserGit::find(None, Some(only)).program(), nix.join("git"));
        }
        assert_eq!(
            UserGit::find(Some("/opt/git".into()), None).program(),
            Path::new("/opt/git")
        );
        assert_eq!(
            UserGit::find(Some("".into()), Some("".into())).program(),
            Path::new("git")
        );
    }

    #[test]
    fn tails_count_characters() {
        assert_eq!(tail("héllo", 3), "llo");
        assert_eq!(tail("ab", 5), "ab");
    }
}
