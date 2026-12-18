//! The store itself: repositories, branches, history and your remote.
//!
//! Repositories are bare git repositories at `<data>/git/<name>.git`; their names and
//! descriptions are rows of `repos`. Pull requests are in [`crate::pulls`], what code sessions
//! do with repositories in [`crate::sessions`].

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use jardin_store::{Db, params};

use crate::command::{ServerGit, UserGit};
use crate::error::{GitError, Result, refuse};
use crate::link::SessionLink;
use crate::model::{Branch, Commit, RemoteResult, Repo, RepoDetail};
use crate::names::{check_branch, check_name, check_new_branch, check_rev, is_name, py_repr};

/// The largest bundle taken, from the UI or from a session.
pub(crate) const BUNDLE_LIMIT: u64 = 512 * 1024 * 1024;
pub(crate) const BUNDLE_TOO_BIG: &str = "The bundle is larger than 512 MB";

/// Push or pull, with your remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteAction {
    Push,
    /// Fast-forward only: a fetch of each branch into itself, never forced.
    Pull,
}

impl RemoteAction {
    fn name(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::Pull => "pull",
        }
    }
}

/// Repositories, branches and pull requests on plain git (see the crate docs).
pub struct GitStore {
    /// `<data>/git`.
    pub(crate) root: PathBuf,
    /// The data folder, whose files are never imported into a repository.
    data: PathBuf,
    pub(crate) db: Db,
    pub(crate) git: ServerGit,
    user: UserGit,
    /// Merges, and changes of a pull request's state, one at a time.
    pub(crate) changing: Mutex<()>,
    /// Repositories are made (and deleted) one at a time, so two of one name never meet.
    making: Mutex<()>,
    sessions: RwLock<Option<Arc<dyn SessionLink>>>,
}

impl GitStore {
    /// The store in the data folder `data` (repositories in `<data>/git`), with its tables.
    pub fn new(data: &Path, db: Db) -> anyhow::Result<Self> {
        let root = data.join("git");
        std::fs::create_dir_all(&root)?;
        crate::schema::migrate(&db)?;
        Ok(Self {
            root,
            data: data.to_path_buf(),
            db,
            git: ServerGit::from_process_env(),
            user: UserGit::discover(),
            changing: Mutex::new(()),
            making: Mutex::new(()),
            sessions: RwLock::new(None),
        })
    }

    /// Pushes and pulls with this git instead of the one [`UserGit::discover`] finds.
    pub fn with_user_git(mut self, user: UserGit) -> Self {
        self.user = user;
        self
    }

    /// Does the store's own work with this git.
    pub fn with_server_git(mut self, git: ServerGit) -> Self {
        self.git = git;
        self
    }

    /// Tells the store about code sessions (see [`SessionLink`]).
    pub fn link_sessions(&self, link: Arc<dyn SessionLink>) {
        *self.sessions.write().unwrap_or_else(|e| e.into_inner()) = Some(link);
    }

    pub(crate) fn sessions(&self) -> Option<Arc<dyn SessionLink>> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The git the store does its own work with.
    pub fn server_git(&self) -> &ServerGit {
        &self.git
    }

    /// `<data>/git`, where the repositories are.
    pub fn root(&self) -> &Path {
        &self.root
    }

    // ------------------------------------------------------------ repositories

    /// The repository's folder; an error when there's no such repository.
    pub fn path(&self, name: &str) -> Result<PathBuf> {
        let p = self.root.join(format!("{}.git", check_name(name)?));
        if !p.is_dir() {
            refuse!("No repository {}", py_repr(name));
        }
        Ok(p)
    }

    pub fn exists(&self, name: &str) -> bool {
        is_name(name) && self.root.join(format!("{name}.git")).is_dir()
    }

    /// Makes repository `name` with `fill` (which gets its folder, not yet there) and registers
    /// it. Whatever goes wrong, or when it has no branches (`empty` says so), the folder goes.
    fn make(
        &self,
        name: &str,
        description: &str,
        empty: &str,
        fill: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Repo> {
        let _one = self.making.lock().unwrap_or_else(|e| e.into_inner());
        let p = self.root.join(format!("{}.git", check_name(name)?));
        if p.exists() {
            refuse!("A repository {} already exists", py_repr(name));
        }
        let filled = fill(&p).and_then(|()| {
            if self.branch_names(&p).is_empty() {
                Err(GitError::refused(empty))
            } else {
                Ok(())
            }
        });
        if let Err(e) = filled {
            let _ = std::fs::remove_dir_all(&p);
            return Err(e);
        }
        self.db.exec(
            "insert or replace into repos(name, description, created) values(?,?,?)",
            params![name, description, jardin_core::time::now()],
        )?;
        self.repo(name)
    }

    /// An empty repository with one empty first commit on `default`, so there is a base to
    /// branch from.
    pub fn create(&self, name: &str, description: &str, default: &str) -> Result<Repo> {
        check_new_branch(default)?;
        self.make(name, description, "The repository has no branch", |p| {
            self.git
                .here()
                .args(["init", "--bare", "-q", "-b", default, "--"])
                .arg(p)
                .ok()?;
            let tree = self.git.at(p).arg("mktree").text()?; // the empty tree
            let commit = self
                .git
                .at(p)
                .args(["commit-tree", &tree, "-m", "Initial commit"])
                .text()?;
            self.git
                .at(p)
                .args(["update-ref", &format!("refs/heads/{default}"), &commit])
                .ok()?;
            Ok(())
        })
    }

    /// A git repository's branches (and tags), or else a folder's files as a first commit.
    ///
    /// The folder is yours to choose, but never one in the server's data folder (sign-ins,
    /// keys, the repositories themselves), and a plain import of a folder that holds the data
    /// folder leaves it out.
    pub fn import_folder(&self, name: &str, folder: &str, description: &str) -> Result<Repo> {
        let src = self.resolve_folder(folder)?;
        let is_git = src.join(".git").exists()
            || (src.join("HEAD").is_file() && src.join("objects").is_dir());
        let empty = format!("{folder} has no branches with commits");
        self.make(name, description, &empty, |p| {
            if is_git {
                self.clone_folder(&src, p)
            } else {
                self.commit_folder(&src, p)
            }
        })
    }

    /// `folder` with `~` expanded and links resolved; refused when it's not a folder or is in
    /// the data folder.
    fn resolve_folder(&self, folder: &str) -> Result<PathBuf> {
        let src = match expand_home(folder).canonicalize() {
            Ok(p) if p.is_dir() => p,
            _ => refuse!("{folder} isn't a folder"),
        };
        if src.starts_with(self.data_folder()) {
            refuse!(
                "{folder} is in the server's data folder, which holds its sign-ins and keys: it can't be imported"
            );
        }
        Ok(src)
    }

    fn data_folder(&self) -> PathBuf {
        self.data
            .canonicalize()
            .unwrap_or_else(|_| self.data.clone())
    }

    fn clone_folder(&self, src: &Path, p: &Path) -> Result<()> {
        self.git
            .here()
            .args(["clone", "--bare", "-q", "--no-hardlinks", "--"])
            .arg(src)
            .arg(p)
            .ok()?;
        self.git.at(p).args(["remote", "remove", "origin"]).run()?;
        Ok(())
    }

    fn commit_folder(&self, src: &Path, p: &Path) -> Result<()> {
        self.git
            .here()
            .args(["init", "--bare", "-q", "-b", "main", "--"])
            .arg(p)
            .ok()?;
        let index = tempfile::tempdir()?;
        let mut add = vec![":(top)".to_string()];
        // The data folder inside the one imported (a JARDIN_DATA in a project folder) stays out.
        if let Ok(rel) = self.data_folder().strip_prefix(src) {
            add.push(format!(":(exclude,top,literal){}", rel.display()));
        }
        let in_folder = || {
            self.git
                .at(src)
                .env("GIT_DIR", p)
                .env("GIT_WORK_TREE", src)
                .env("GIT_INDEX_FILE", index.path().join("index"))
        };
        in_folder().args(["add", "-A", "--"]).args(&add).ok()?;
        let tree = in_folder().arg("write-tree").text()?;
        let label = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let commit = self
            .git
            .at(p)
            .args(["commit-tree", &tree, "-m", &format!("Import of {label}")])
            .text()?;
        self.git
            .at(p)
            .args(["update-ref", "refs/heads/main", &commit])
            .ok()?;
        Ok(())
    }

    /// A repository from a bundle's bytes (the UI's upload).
    pub fn import_bundle(&self, name: &str, data: &[u8], description: &str) -> Result<Repo> {
        if data.len() as u64 > BUNDLE_LIMIT {
            refuse!("{BUNDLE_TOO_BIG}");
        }
        let mut f = self.incoming()?;
        std::io::Write::write_all(&mut f, data)?;
        self.import_bundle_file(name, f.path(), description)
    }

    /// A private file to receive a bundle in, next to the repositories (a bundle can be large:
    /// the system's temporary folder may be in memory). Removed when dropped.
    pub fn incoming(&self) -> Result<tempfile::NamedTempFile> {
        Ok(tempfile::Builder::new()
            .prefix(".incoming-")
            .suffix(".bundle")
            .tempfile_in(&self.root)?)
    }

    /// A repository from a bundle file the server holds (not one a session wrote: see
    /// [`GitStore::import_session_branch`]).
    pub fn import_bundle_file(&self, name: &str, file: &Path, description: &str) -> Result<Repo> {
        self.make(name, description, "The bundle has no branches", |p| {
            self.git
                .here()
                .args(["clone", "--bare", "-q", "--"])
                .arg(file)
                .arg(p)
                .ok()?;
            self.git.at(p).args(["remote", "remove", "origin"]).run()?;
            Ok(())
        })
    }

    /// The repository, its row and its pull requests.
    pub fn delete(&self, name: &str) -> Result<()> {
        let _one = self.making.lock().unwrap_or_else(|e| e.into_inner());
        let p = self.path(name)?;
        std::fs::remove_dir_all(&p)?;
        self.db.tx(|tx| {
            tx.execute("delete from repos where name=?", [name])?;
            tx.execute("delete from pull_requests where repo=?", [name])?;
            Ok(())
        })?;
        Ok(())
    }

    /// Every repository, by name, without its branches.
    pub fn repos(&self) -> Result<Vec<Repo>> {
        let mut names: Vec<String> = std::fs::read_dir(&self.root)?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".git"))
                    .map(str::to_string)
            })
            .collect();
        names.sort();
        let mut out = Vec::new();
        for name in names {
            match self.describe(&name, false) {
                Ok(r) => out.push(r),
                Err(GitError::Refused(_)) => continue, // not one of ours (a stray folder)
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// One repository, with its branches.
    pub fn repo(&self, name: &str) -> Result<Repo> {
        self.describe(name, true)
    }

    fn describe(&self, name: &str, full: bool) -> Result<Repo> {
        let p = self.path(name)?;
        let row = self.db.q1(
            "select description, created from repos where name=?",
            [name],
        )?;
        let description = row
            .as_ref()
            .and_then(|r| r.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let created = row
            .as_ref()
            .and_then(|r| r.get("created"))
            .and_then(|v| v.as_f64());
        let open_prs: i64 = self.db.with(|c| {
            c.query_row(
                "select count(*) from pull_requests where repo=? and state='open'",
                [name],
                |r| r.get(0),
            )
        })?;
        let detail = if full {
            RepoDetail::Full {
                branches: self.branches(name)?,
                git: self.user_git(),
            }
        } else {
            RepoDetail::Light {
                branch_count: self.branch_names(&p).len(),
            }
        };
        Ok(Repo {
            name: name.to_string(),
            description,
            created,
            default: self.default_branch(&p)?,
            open_prs,
            origin: self.origin(name)?,
            detail,
        })
    }

    // ------------------------------------------------------------ your remote (origin)

    /// The git that pushes and pulls: yours (see [`UserGit`]).
    pub fn user_git(&self) -> String {
        self.user.program().display().to_string()
    }

    pub fn origin(&self, name: &str) -> Result<String> {
        let out = self
            .git
            .at(&self.path(name)?)
            .args(["config", "--get", "remote.origin.url"])
            .run()?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Sets your remote, or with "" removes it.
    pub fn set_origin(&self, name: &str, url: &str) -> Result<()> {
        let p = self.path(name)?;
        let url = url.trim();
        if url.is_empty() {
            self.git.at(&p).args(["remote", "remove", "origin"]).run()?;
            return Ok(());
        }
        // An option (`--upload-pack=...`), or a transport that runs a command, isn't a remote.
        if url.starts_with('-')
            || url.contains(['\n', '\r', '\t', '\0'])
            || url.to_lowercase().starts_with("ext::")
        {
            refuse!("That isn't a git URL");
        }
        let verb = if self.origin(name)?.is_empty() {
            "add"
        } else {
            "set-url"
        };
        self.git.at(&p).args(["remote", verb, "origin", url]).ok()?;
        Ok(())
    }

    /// Pushes, or pulls (fast-forward only), the branches named, or the default one; with
    /// `all`, every branch but the sessions' `session/...`. With your own git; nothing is forced.
    pub fn remote(
        &self,
        name: &str,
        action: RemoteAction,
        branches: &[String],
        all: bool,
    ) -> Result<RemoteResult> {
        let p = self.path(name)?;
        if self.origin(name)?.is_empty() {
            refuse!("{name} has no origin: set it first");
        }
        let have = self.branch_names(&p);
        let chosen: Vec<String> = if all {
            have.iter()
                .filter(|b| !b.starts_with("session/"))
                .cloned()
                .collect()
        } else if branches.is_empty() {
            vec![self.default_branch(&p)?]
        } else {
            branches
                .iter()
                .map(|b| check_branch(b).map(str::to_string))
                .collect::<Result<_>>()?
        };
        if action == RemoteAction::Push {
            let missing: Vec<&str> = chosen
                .iter()
                .filter(|b| !have.contains(b))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                refuse!("No branch {}", missing.join(", "));
            }
        }
        if chosen.is_empty() {
            refuse!("No branches");
        }
        // No "+": a branch that went its own way on either side isn't overwritten.
        let refspecs: Vec<String> = chosen
            .iter()
            .map(|b| format!("refs/heads/{b}:refs/heads/{b}"))
            .collect();
        let verb = if action == RemoteAction::Push {
            "push"
        } else {
            "fetch"
        };
        let output = self.user.remote(&p, verb, action.name(), &refspecs)?;
        Ok(RemoteResult {
            ok: true,
            branches: chosen,
            output,
            git: self.user_git(),
        })
    }

    // ------------------------------------------------------------ branches

    /// The repository's default branch (its HEAD); "main" when HEAD names none.
    pub fn default_branch(&self, p: &Path) -> Result<String> {
        let out = self.git.at(p).args(["symbolic-ref", "-q", "HEAD"]).run()?;
        let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(head
            .strip_prefix("refs/heads/")
            .filter(|b| !b.is_empty())
            .unwrap_or("main")
            .to_string())
    }

    /// The branches' names (without `refs/heads/`, even where a tag has the same name).
    pub fn branch_names(&self, p: &Path) -> Vec<String> {
        match self
            .git
            .at(p)
            .args(["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"])
            .run()
        {
            Ok(out) if out.success() => String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn has_branch(&self, name: &str, branch: &str) -> Result<bool> {
        self.has_branch_at(&self.path(name)?, branch)
    }

    pub(crate) fn has_branch_at(&self, p: &Path, branch: &str) -> Result<bool> {
        let r = format!("refs/heads/{}", check_branch(branch)?);
        Ok(self
            .git
            .at(p)
            .args(["show-ref", "--verify", "--quiet", "--end-of-options", &r])
            .run()?
            .success())
    }

    /// Every branch, the most recently changed first, with how far it is from the default one.
    pub fn branches(&self, name: &str) -> Result<Vec<Branch>> {
        let p = self.path(name)?;
        let default = self.default_branch(&p)?;
        let has_default = self.branch_names(&p).contains(&default);
        let fmt =
            "--format=%(refname:lstrip=2)%00%(objectname)%00%(committerdate:unix)%00%(subject)";
        let listed = self
            .git
            .at(&p)
            .args(["for-each-ref", fmt, "--sort=-committerdate", "refs/heads"])
            .text()?;
        let mut rows = Vec::new();
        for line in listed.lines().filter(|l| !l.is_empty()) {
            let mut parts = line.splitn(4, '\0');
            let (b, sha, when, subject) = (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
            );
            let (mut ahead, mut behind) = (0, 0);
            if b != default && has_default {
                let range = format!("refs/heads/{default}...refs/heads/{b}");
                let lr = self
                    .git
                    .at(&p)
                    .args([
                        "rev-list",
                        "--left-right",
                        "--count",
                        "--end-of-options",
                        &range,
                    ])
                    .text()?;
                let mut n = lr.split_whitespace().map(|x| x.parse::<i64>().unwrap_or(0));
                behind = n.next().unwrap_or(0);
                ahead = n.next().unwrap_or(0);
            }
            rows.push(Branch {
                name: b.to_string(),
                sha: sha.to_string(),
                when: when.parse().unwrap_or(0),
                subject: subject.to_string(),
                default: b == default,
                ahead,
                behind,
            });
        }
        Ok(rows)
    }

    /// A new branch `branch` at `start` (a branch or a commit).
    pub fn create_branch(&self, name: &str, branch: &str, start: &str) -> Result<()> {
        let p = self.path(name)?;
        check_new_branch(branch)?;
        if self.has_branch_at(&p, branch)? {
            refuse!("The branch {branch} already exists");
        }
        let sha = self.resolve(name, start)?;
        // The empty old value: only if it still doesn't exist.
        self.git
            .at(&p)
            .args([
                "update-ref",
                "--end-of-options",
                &format!("refs/heads/{branch}"),
                &sha,
                "",
            ])
            .ok()?;
        Ok(())
    }

    pub fn delete_branch(&self, name: &str, branch: &str) -> Result<()> {
        let p = self.path(name)?;
        check_branch(branch)?;
        if branch == self.default_branch(&p)? {
            refuse!("The default branch can't be deleted");
        }
        if !self.has_branch_at(&p, branch)? {
            refuse!("No branch {branch}");
        }
        let used = self.db.q1(
            "select 1 from pull_requests where repo=? and state='open' and (source=? or target=?)",
            params![name, branch, branch],
        )?;
        if used.is_some() {
            refuse!("{branch} has an open pull request; close it first");
        }
        self.git
            .at(&p)
            .args([
                "update-ref",
                "-d",
                "--end-of-options",
                &format!("refs/heads/{branch}"),
            ])
            .ok()?;
        Ok(())
    }

    pub fn set_default(&self, name: &str, branch: &str) -> Result<()> {
        let p = self.path(name)?;
        if !self.has_branch_at(&p, branch)? {
            refuse!("No branch {branch}");
        }
        self.git
            .at(&p)
            .args([
                "symbolic-ref",
                "--end-of-options",
                "HEAD",
                &format!("refs/heads/{branch}"),
            ])
            .ok()?;
        Ok(())
    }

    /// The commit `rev` names (a branch, a tag, a commit, `main~2`).
    pub fn resolve(&self, name: &str, rev: &str) -> Result<String> {
        self.resolve_at(&self.path(name)?, name, rev)
    }

    pub(crate) fn resolve_at(&self, p: &Path, name: &str, rev: &str) -> Result<String> {
        check_rev(rev, name)?;
        let out = self
            .git
            .at(p)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ])
            .run()?;
        if !out.success() {
            refuse!("{rev} isn't a branch or commit of {name}");
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Up to `limit` commits of `rev`, the newest first; with `since`, only those after it.
    pub fn log(
        &self,
        name: &str,
        rev: &str,
        limit: usize,
        since: Option<&str>,
    ) -> Result<Vec<Commit>> {
        let p = self.path(name)?;
        check_rev(rev, name)?;
        let range = match since {
            Some(s) => format!("{}..{rev}", check_rev(s, name)?),
            None => rev.to_string(),
        };
        // --end-of-options: whatever the range says, git takes it as a revision, never an option
        // (`--output=<file>` would write that file).
        let listed = self
            .git
            .at(&p)
            .args([
                "log",
                "--format=%H%x00%an%x00%at%x00%s",
                &format!("-n{limit}"),
                "--end-of-options",
                &range,
                "--",
            ])
            .text()?;
        Ok(listed
            .lines()
            .filter(|l| !l.is_empty())
            .map(|line| {
                let mut parts = line.splitn(4, '\0');
                let mut next = || parts.next().unwrap_or("").to_string();
                let (sha, author, when, subject) = (next(), next(), next(), next());
                Commit {
                    sha,
                    author,
                    when: when.parse().unwrap_or(0),
                    subject,
                }
            })
            .collect())
    }
}

/// `~` and `~/...` as your home folder (as Python's `expanduser`).
fn expand_home(folder: &str) -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    match folder.strip_prefix('~') {
        Some("") => home().unwrap_or_else(|| PathBuf::from(folder)),
        Some(rest) if rest.starts_with('/') => home()
            .map(|h| h.join(rest.trim_start_matches('/')))
            .unwrap_or_else(|| PathBuf::from(folder)),
        _ => PathBuf::from(folder),
    }
}
