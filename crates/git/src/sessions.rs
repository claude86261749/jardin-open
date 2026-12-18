//! What code sessions do with repositories.
//!
//! A session never reaches the store's repositories. It works in clones of its own
//! ([`GitStore::clone_into`]) and hands its branch back as a git bundle, a plain file with no
//! configuration or hooks of its own, which [`GitStore::import_session_branch`] checks and
//! fetches, only into the session's own `session/<id>/...` branches.
//!
//! The bundle is in a folder the sandboxed agent can write, so it is handled as hostile: opened
//! once, without following a link, only if it is a regular file (not a FIFO that would hang the
//! server, not a device that never ends), at most 512 MB, and copied into a private file first.
//! Everything after works on that copy, so the agent can't swap the file between the check and
//! the fetch. A link among the folders above it changes nothing of this: whatever the path leads
//! to is opened once, the same way, and has to be a bundle of this session's own branch.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use rustix::fs::{Mode, OFlags};

use crate::error::{GitError, Result, refuse};
use crate::names::check_new_branch;
use crate::store::{BUNDLE_LIMIT, BUNDLE_TOO_BIG, GitStore};

impl GitStore {
    /// A working clone for a session at `dest`: `branch` made from `base`, with no remote, and
    /// commits made there by `author_name <author_email>`. Returns the base commit.
    ///
    /// On an `Arc<GitStore>`, `git.clone_into(..)` finds `ToOwned::clone_into` first: call it as
    /// `GitStore::clone_into(&git, ..)` (or on `&*git`).
    pub fn clone_into(
        &self,
        name: &str,
        dest: &Path,
        base: &str,
        branch: &str,
        author_name: &str,
        author_email: &str,
    ) -> Result<String> {
        let p = self.path(name)?;
        check_new_branch(branch)?;
        let sha = self.resolve_at(&p, name, base)?;
        self.git
            .here()
            .args(["clone", "-q", "--no-hardlinks", "--no-checkout", "--"])
            .arg(&p)
            .arg(dest)
            .ok()?;
        self.git
            .at(dest)
            .args(["remote", "remove", "origin"])
            .ok()?;
        // The trailing "--" makes the commit a commit, never a path.
        self.git
            .at(dest)
            .args(["checkout", "-q", "-b", branch, &sha, "--"])
            .ok()?;
        self.git
            .at(dest)
            .args(["config", "--end-of-options", "user.name", author_name])
            .ok()?;
        self.git
            .at(dest)
            .args(["config", "--end-of-options", "user.email", author_email])
            .ok()?;
        Ok(sha)
    }

    /// Takes `branch` from a session's bundle into the repository, only as one of the session's
    /// own branches (`session/<session>/...`), and returns its commit. See the module docs for
    /// how the bundle is handled.
    pub fn import_session_branch(
        &self,
        name: &str,
        bundle: &Path,
        branch: &str,
        session: &str,
    ) -> Result<String> {
        let p = self.path(name)?;
        if session.is_empty() || session.contains(['/', '\0']) || session.starts_with('.') {
            refuse!("Not a session id: {session}");
        }
        let prefix = format!("session/{session}/");
        if !branch.starts_with(&prefix) {
            refuse!("A session may only hand back branches under {prefix}");
        }
        check_new_branch(branch)?;
        let copy = self.private_copy(bundle)?;
        let path = copy.path();

        self.git
            .at(&p)
            .args(["bundle", "verify", "-q", "--"])
            .arg(path)
            .ok()?;
        let heads = self
            .git
            .at(&p)
            .args(["bundle", "list-heads", "--"])
            .arg(path)
            .text()?;
        let full = format!("refs/heads/{branch}");
        let listed = heads.lines().filter(|h| !h.is_empty()).any(|h| {
            let r = h.split_once(' ').map_or(h, |(_, r)| r);
            r == full || r == branch
        });
        if !listed {
            refuse!("The bundle doesn't have {branch}");
        }
        // Only this one ref: the session's own branch, which it may rewrite (hence the "+").
        self.git
            .at(&p)
            .args(["fetch", "-q", "--no-tags", "--"])
            .arg(path)
            .arg(format!("+{full}:{full}"))
            .ok()?;
        self.resolve_at(&p, name, &full)
    }

    /// The session's bundle, opened once and safely, copied into a private file of ours.
    fn private_copy(&self, bundle: &Path) -> Result<tempfile::NamedTempFile> {
        let mut file = open_untrusted(bundle)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            refuse!("The bundle isn't a plain file");
        }
        if meta.len() > BUNDLE_LIMIT {
            refuse!("{BUNDLE_TOO_BIG}");
        }
        let mut copy = self.incoming()?;
        // It may still grow while we read: never more than the limit.
        let copied = std::io::copy(&mut (&mut file).take(BUNDLE_LIMIT + 1), copy.as_file_mut())?;
        if copied > BUNDLE_LIMIT {
            refuse!("{BUNDLE_TOO_BIG}");
        }
        copy.as_file_mut().flush()?;
        Ok(copy)
    }
}

/// Opens a file a sandboxed agent controls: never through a link at the end (`O_NOFOLLOW`), and
/// without waiting (`O_NONBLOCK`: opening a FIFO for reading would otherwise wait for a writer).
fn open_untrusted(path: &Path) -> Result<File> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => Ok(File::from(fd)),
        Err(rustix::io::Errno::LOOP) => {
            Err(GitError::refused("The bundle is a link, not a plain file"))
        }
        Err(rustix::io::Errno::NOENT) => Err(GitError::Refused(format!(
            "No bundle at {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ))),
        Err(e) => Err(GitError::Refused(format!("Can't open the bundle: {e}"))),
    }
}
