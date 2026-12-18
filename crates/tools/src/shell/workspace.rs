//! The sandbox's workspaces: one folder per chat, mounted at `/work`, kept between commands.
//!
//! - **A private root.** Workspaces live in `<data>/sandbox` (or `$JARDIN_SANDBOX_DIR`), made
//!   with mode 0700 and checked before every use: a real directory, not a symlink, owned by
//!   this user. (The Python server used a predictable shared `/tmp/as-plugin-sandbox` that
//!   another user could have made first.)
//! - **Paths stay beneath the workspace.** `shell_read_file`, `shell_write_file` and
//!   `shell_show_file` resolve the model's path with `openat2(RESOLVE_BENEATH |
//!   RESOLVE_NO_MAGICLINKS)` relative to the workspace's directory handle, so a symlink the
//!   sandbox made can never lead outside it, not even one swapped in between a check and the
//!   open (the Python server checked the path first and opened it afterwards).
//! - Workspaces unused for `keep_days` are deleted (checked at most hourly), and a chat's goes
//!   when the chat is deleted.

use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;

use crate::toolset::ToolError;

/// How often old workspaces are looked for.
const CLEAN_EVERY: Duration = Duration::from_secs(3600);

/// The folder that holds every chat's workspace.
pub struct Workspaces {
    root: PathBuf,
    last_clean: Mutex<Option<Instant>>,
}

/// One chat's workspace, opened.
pub struct Workspace {
    pub path: PathBuf,
    dir: OwnedFd,
}

/// The workspace folder name of a chat.
pub fn folder_name(chat_id: &str) -> String {
    let id = if chat_id.is_empty() {
        "default"
    } else {
        chat_id
    };
    let clean: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    clean.chars().take(64).collect()
}

/// The path the model gave, relative to `/work` (`/work/a`, `a` and `/a` are all `a`).
fn relative(path: &str) -> &str {
    let rel = if path == "/work" || path.starts_with("/work/") {
        &path[5..]
    } else {
        path
    };
    rel.trim_start_matches('/')
}

/// `rel` with `.` and `..` folded away, for showing as `/work/...` (resolution itself is the
/// kernel's, beneath the workspace).
fn normalized(rel: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for c in rel.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    parts.join("/")
}

fn outside(path: &str) -> ToolError {
    ToolError::value(format!("{path} is outside the workspace (/work)"))
}

/// Opens `rel` beneath `dir`: never above it, never through a magic link (`/proc/self/...`),
/// never through an absolute symlink.
fn open_beneath(dir: &OwnedFd, rel: &str, flags: OFlags, mode: Mode) -> Result<OwnedFd, Errno> {
    let rel = if rel.is_empty() { "." } else { rel };
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
    for _ in 0..8 {
        match rustix::fs::openat2(dir, rel, flags | OFlags::CLOEXEC, mode, resolve) {
            // A rename elsewhere raced with the lookup; the kernel asks to try again.
            Err(Errno::AGAIN) => continue,
            Err(Errno::NOSYS) => return open_beneath_walk(dir, rel, flags, mode),
            r => return r,
        }
    }
    Err(Errno::AGAIN)
}

/// For kernels without openat2 (before 5.6): one component at a time, refusing every symlink.
fn open_beneath_walk(
    dir: &OwnedFd,
    rel: &str,
    flags: OFlags,
    mode: Mode,
) -> Result<OwnedFd, Errno> {
    let parts: Vec<&str> = rel
        .split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .collect();
    let mut stack: Vec<OwnedFd> = vec![rustix::io::fcntl_dupfd_cloexec(dir.as_fd(), 0)?];
    for (i, part) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        if *part == ".." {
            if stack.len() == 1 {
                return Err(Errno::XDEV);
            }
            stack.pop();
            continue;
        }
        let top = stack.last().ok_or(Errno::XDEV)?;
        if last {
            return rustix::fs::openat(
                top,
                *part,
                flags | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                mode,
            );
        }
        let dirflags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let next = rustix::fs::openat(top, *part, dirflags, Mode::empty())?;
        stack.push(next);
    }
    // The path ends at a folder ("" or "..").
    let top = stack.last().ok_or(Errno::XDEV)?;
    rustix::fs::openat(top, ".", flags | OFlags::CLOEXEC, mode)
}

/// An error about a path: escaping the workspace is told with the path as the model gave it,
/// other errors with its `/work/...` form.
fn fail(e: Errno, path: &str, shown: &str) -> ToolError {
    if e == Errno::XDEV {
        return outside(path);
    }
    ToolError::os(&std::io::Error::from_raw_os_error(e.raw_os_error()), shown)
}

fn os_error(e: Errno, shown: &str) -> ToolError {
    fail(e, shown, shown)
}

impl Workspaces {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            last_clean: Mutex::new(None),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Makes the root if it is missing, and checks that it is this user's private folder.
    pub fn check_root(&self) -> Result<OwnedFd, String> {
        let root = &self.root;
        if std::fs::symlink_metadata(root).is_err() {
            if let Some(parent) = root.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("couldn't make {}: {e}", parent.display()))?;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(root) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("couldn't make {}: {e}", root.display())),
            }
        }
        let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY;
        let fd = rustix::fs::open(root, flags, Mode::empty()).map_err(|e| {
            format!(
                "the sandbox folder {} isn't a plain folder ({e})",
                root.display()
            )
        })?;
        let st = rustix::fs::fstat(&fd).map_err(|e| e.to_string())?;
        if st.st_uid != rustix::process::geteuid().as_raw() {
            return Err(format!(
                "the sandbox folder {} belongs to another user",
                root.display()
            ));
        }
        if st.st_mode & 0o077 != 0 {
            rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o700)).map_err(|e| e.to_string())?;
        }
        Ok(fd)
    }

    /// The chat's workspace, made if missing and marked as used now. Old ones are cleaned
    /// up on the way (at most hourly).
    pub fn open(&self, chat_id: &str, keep_days: f64) -> Result<Workspace, ToolError> {
        let root = self.check_root().map_err(ToolError::runtime)?;
        if keep_days > 0.0 {
            let due = {
                let mut last = self.last_clean.lock().unwrap_or_else(|p| p.into_inner());
                let due = last.is_none_or(|t| t.elapsed() > CLEAN_EVERY);
                if due {
                    *last = Some(Instant::now());
                }
                due
            };
            if due {
                self.clean_old(keep_days);
            }
        }
        let name = folder_name(chat_id);
        match rustix::fs::mkdirat(&root, name.as_str(), Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(os_error(e, "/work")),
        }
        let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = rustix::fs::openat(&root, name.as_str(), flags, Mode::empty())
            .map_err(|e| os_error(e, "/work"))?;
        let now = rustix::fs::Timespec {
            tv_sec: 0,
            tv_nsec: rustix::fs::UTIME_NOW,
        };
        let _ = rustix::fs::futimens(
            &dir,
            &rustix::fs::Timestamps {
                last_access: now,
                last_modification: now,
            },
        );
        Ok(Workspace {
            path: self.root.join(&name),
            dir,
        })
    }

    /// Deletes a chat's workspace.
    pub fn forget(&self, chat_id: &str) {
        if self.check_root().is_ok() {
            let ws = self.root.join(folder_name(chat_id));
            if std::fs::symlink_metadata(&ws).is_ok_and(|m| m.is_dir()) {
                let _ = std::fs::remove_dir_all(&ws);
            }
        }
    }

    fn clean_old(&self, days: f64) {
        let Ok(dir) = std::fs::read_dir(&self.root) else {
            return;
        };
        let max_age = Duration::from_secs_f64((days * 86400.0).max(0.0));
        for e in dir.flatten() {
            if e.file_name() == ".etc" {
                continue;
            }
            let Ok(m) = e.path().symlink_metadata() else {
                continue;
            };
            let age = m
                .modified()
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok());
            if m.is_dir() && age.is_some_and(|a| a > max_age) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// `/etc/passwd`, `/etc/group` and `/etc/hosts` for the sandbox (its user is `sandbox`,
    /// uid 1000), kept in `<root>/.etc`.
    pub fn etc(&self) -> Result<PathBuf, String> {
        self.check_root()?;
        let etc = self.root.join(".etc");
        if std::fs::symlink_metadata(&etc).is_err() {
            let _ = std::fs::DirBuilder::new().mode(0o700).create(&etc);
        }
        let ours =
            |m: std::fs::Metadata| m.is_dir() && m.uid() == rustix::process::geteuid().as_raw();
        if !std::fs::symlink_metadata(&etc).is_ok_and(ours) {
            return Err(format!("{} isn't a plain folder", etc.display()));
        }
        for (name, text) in [
            (
                "passwd",
                "root:x:0:0::/:/bin/sh\nsandbox:x:1000:1000:sandbox:/work:/bin/sh\n",
            ),
            ("group", "root:x:0:\nsandbox:x:1000:\n"),
            ("hosts", "127.0.0.1 localhost sandbox\n::1 localhost\n"),
        ] {
            let f = etc.join(name);
            if std::fs::read_to_string(&f).ok().as_deref() != Some(text) {
                let tmp = etc.join(format!("{name}.tmp"));
                std::fs::write(&tmp, text)
                    .and_then(|_| std::fs::rename(&tmp, &f))
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(etc)
    }
}

impl Workspace {
    /// Reads a regular file beneath the workspace; `max` refuses larger files with its text.
    /// Returns the bytes and the file's name.
    pub fn read(
        &self,
        path: &str,
        max: Option<(u64, &str)>,
    ) -> Result<(Vec<u8>, String), ToolError> {
        let rel = relative(path);
        let shown = format!("/work/{}", normalized(rel));
        // O_NONBLOCK: a FIFO the sandbox made must not hang the server.
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY;
        let fd = open_beneath(&self.dir, rel, flags, Mode::empty())
            .map_err(|e| fail(e, path, &shown))?;
        let st = rustix::fs::fstat(&fd).map_err(|e| os_error(e, &shown))?;
        match FileType::from_raw_mode(st.st_mode as _) {
            FileType::RegularFile => {}
            FileType::Directory => return Err(os_error(Errno::ISDIR, &shown)),
            _ => return Err(ToolError::value(format!("{path} isn't a regular file"))),
        }
        if let Some((limit, why)) = max {
            if st.st_size as u64 > limit {
                return Err(ToolError::value(why.to_string()));
            }
        }
        let mut data = Vec::with_capacity(st.st_size.max(0) as usize);
        std::fs::File::from(fd)
            .read_to_end(&mut data)
            .map_err(|e| ToolError::os(&e, &shown))?;
        let name = normalized(rel)
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_string();
        Ok((data, name))
    }

    /// Writes a file beneath the workspace, making its folders. A symlink in its place is
    /// replaced by the file (never written through). Returns its `/work/...` path.
    pub fn write(&self, path: &str, data: &[u8]) -> Result<String, ToolError> {
        let rel = relative(path).trim_end_matches('/');
        let shown = format!("/work/{}", normalized(rel));
        let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        if name.is_empty() || name == "." || name == ".." {
            // The workspace itself, or a folder: Python's open() said the same.
            open_beneath(
                &self.dir,
                rel,
                OFlags::PATH | OFlags::DIRECTORY,
                Mode::empty(),
            )
            .map_err(|e| fail(e, path, &shown))?;
            return Err(os_error(Errno::ISDIR, &shown));
        }
        let dir = self.make_dirs(parent, path, &shown)?;
        match rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => match FileType::from_raw_mode(st.st_mode as _) {
                FileType::Symlink => {
                    // Only a link that stays inside may be replaced; one pointing outside is
                    // refused, as before.
                    if let Err(Errno::XDEV) =
                        open_beneath(&self.dir, rel, OFlags::PATH, Mode::empty())
                    {
                        return Err(outside(path));
                    }
                    rustix::fs::unlinkat(&dir, name, AtFlags::empty())
                        .map_err(|e| os_error(e, &shown))?;
                }
                FileType::Directory => return Err(os_error(Errno::ISDIR, &shown)),
                _ => {}
            },
            Err(Errno::NOENT) => {}
            Err(e) => return Err(os_error(e, &shown)),
        }
        let flags = OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::TRUNC
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC;
        let fd = rustix::fs::openat(&dir, name, flags, Mode::from_raw_mode(0o644)).map_err(
            |e| match e {
                // Something put a symlink there since: refused, not followed.
                Errno::LOOP => outside(path),
                e => os_error(e, &shown),
            },
        )?;
        let st = rustix::fs::fstat(&fd).map_err(|e| os_error(e, &shown))?;
        if FileType::from_raw_mode(st.st_mode as _) != FileType::RegularFile {
            return Err(ToolError::value(format!("{path} isn't a regular file")));
        }
        std::fs::File::from(fd)
            .write_all(data)
            .map_err(|e| ToolError::os(&e, &shown))?;
        Ok(shown)
    }

    /// The folder `parent` (relative to the workspace), made if missing, each step resolved
    /// beneath the workspace.
    fn make_dirs(&self, parent: &str, path: &str, shown: &str) -> Result<OwnedFd, ToolError> {
        let dirflags = OFlags::RDONLY | OFlags::DIRECTORY;
        let err = |e: Errno| fail(e, path, shown);
        match open_beneath(&self.dir, parent, dirflags, Mode::empty()) {
            Ok(fd) => return Ok(fd),
            Err(Errno::NOENT) => {}
            Err(e) => return Err(err(e)),
        }
        let mut cur = rustix::io::fcntl_dupfd_cloexec(self.dir.as_fd(), 0).map_err(err)?;
        let mut so_far = String::new();
        for part in parent.split('/').filter(|p| !p.is_empty() && *p != ".") {
            if !so_far.is_empty() {
                so_far.push('/');
            }
            so_far.push_str(part);
            cur = match open_beneath(&self.dir, &so_far, dirflags, Mode::empty()) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => {
                    match rustix::fs::mkdirat(&cur, part, Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(e) => return Err(err(e)),
                    }
                    open_beneath(&self.dir, &so_far, dirflags, Mode::empty()).map_err(err)?
                }
                Err(e) => return Err(err(e)),
            };
        }
        Ok(cur)
    }

    /// Deletes everything in the workspace.
    pub fn reset(&self) -> Result<(), ToolError> {
        let _ = std::fs::remove_dir_all(&self.path);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&self.path)
            .map_err(|e| ToolError::os(&e, "/work"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn ws() -> (tempfile::TempDir, Workspaces) {
        let dir = tempfile::tempdir().unwrap();
        let w = Workspaces::new(dir.path().join("sandbox"));
        (dir, w)
    }

    #[test]
    fn names() {
        assert_eq!(folder_name("abc-1_2"), "abc-1_2");
        assert_eq!(folder_name("a/b.c"), "a_b_c");
        assert_eq!(folder_name(""), "default");
        assert_eq!(folder_name(&"x".repeat(100)).len(), 64);
        assert_eq!(relative("/work/a/b"), "a/b");
        assert_eq!(relative("/work"), "");
        assert_eq!(relative("/etc/passwd"), "etc/passwd");
        assert_eq!(relative("/workshop"), "workshop");
        assert_eq!(normalized("a/./b/../c"), "a/c");
    }

    #[test]
    fn root_is_private_and_ours() {
        let (dir, w) = ws();
        w.check_root().unwrap();
        let m = std::fs::metadata(w.root()).unwrap();
        assert_eq!(m.mode() & 0o777, 0o700);
        // A symlink in place of the root is refused.
        let other = dir.path().join("elsewhere");
        std::fs::create_dir(&other).unwrap();
        let w2 = Workspaces::new(dir.path().join("link"));
        std::os::unix::fs::symlink(&other, w2.root()).unwrap();
        assert!(w2.check_root().is_err());
        assert!(w2.open("c", 7.0).is_err());
        // A root others can read is made private again.
        std::fs::set_permissions(w.root(), std::fs::Permissions::from_mode(0o755)).unwrap();
        w.check_root().unwrap();
        assert_eq!(std::fs::metadata(w.root()).unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn files_round_trip() {
        let (_dir, w) = ws();
        let ws = w.open("chat1", 7.0).unwrap();
        assert_eq!(ws.write("a/b/c.txt", b"hi").unwrap(), "/work/a/b/c.txt");
        assert_eq!(
            ws.read("/work/a/b/c.txt", None).unwrap(),
            (b"hi".to_vec(), "c.txt".into())
        );
        assert_eq!(ws.write("/work/d.txt", b"x").unwrap(), "/work/d.txt");
        let e = ws.read("nope.txt", None).unwrap_err().to_string();
        assert_eq!(
            e,
            "FileNotFoundError: [Errno 2] No such file or directory: '/work/nope.txt'"
        );
        assert!(
            ws.read("a", None)
                .unwrap_err()
                .to_string()
                .starts_with("IsADirectoryError")
        );
        assert!(
            ws.write("/work", b"x")
                .unwrap_err()
                .to_string()
                .starts_with("IsADirectoryError")
        );
        assert_eq!(
            ws.read("../x", None).unwrap_err().to_string(),
            "ValueError: ../x is outside the workspace (/work)"
        );
        let e = ws.write("a/../../x", b"x").unwrap_err().to_string();
        assert_eq!(e, "ValueError: a/../../x is outside the workspace (/work)");
        let big = ws
            .read("a/b/c.txt", Some((1, "the file is over 1 byte")))
            .unwrap_err();
        assert_eq!(big.to_string(), "ValueError: the file is over 1 byte");
        ws.reset().unwrap();
        assert!(ws.read("d.txt", None).is_err());
    }

    #[test]
    fn walking_without_openat2() {
        let (_dir, w) = ws();
        let ws = w.open("walk", 7.0).unwrap();
        ws.write("a/b.txt", b"1").unwrap();
        std::os::unix::fs::symlink("b.txt", ws.path.join("a/l")).unwrap();
        let ro = OFlags::RDONLY;
        assert!(open_beneath_walk(&ws.dir, "a/b.txt", ro, Mode::empty()).is_ok());
        assert!(open_beneath_walk(&ws.dir, "a/../a/b.txt", ro, Mode::empty()).is_ok());
        assert_eq!(
            open_beneath_walk(&ws.dir, "../x", ro, Mode::empty()).unwrap_err(),
            Errno::XDEV
        );
        assert_eq!(
            open_beneath_walk(&ws.dir, "a/l", ro, Mode::empty()).unwrap_err(),
            Errno::LOOP
        );
        assert!(open_beneath_walk(&ws.dir, "a/..", ro | OFlags::DIRECTORY, Mode::empty()).is_ok());
    }

    #[test]
    fn symlinks_never_lead_outside() {
        let (dir, w) = ws();
        let ws = w.open("chat2", 7.0).unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "secret").unwrap();
        // Absolute and relative links out of the workspace, to a file and to a folder.
        std::os::unix::fs::symlink(&secret, ws.path.join("abs")).unwrap();
        std::os::unix::fs::symlink("../../secret.txt", ws.path.join("rel")).unwrap();
        std::os::unix::fs::symlink(dir.path(), ws.path.join("dirlink")).unwrap();
        for p in [
            "abs",
            "rel",
            "dirlink/secret.txt",
            "/work/dirlink/secret.txt",
        ] {
            let e = ws.read(p, None).unwrap_err().to_string();
            assert!(e.contains("outside the workspace"), "{p}: {e}");
        }
        for p in ["abs", "rel", "dirlink/new.txt"] {
            let e = ws.write(p, b"pwned").unwrap_err().to_string();
            assert!(e.contains("outside the workspace"), "{p}: {e}");
        }
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "secret");
        assert!(!dir.path().join("new.txt").exists());
        // A link that stays inside is followed for reading and replaced for writing.
        std::fs::write(ws.path.join("real.txt"), "inside").unwrap();
        std::os::unix::fs::symlink("real.txt", ws.path.join("inner")).unwrap();
        assert_eq!(ws.read("inner", None).unwrap().0, b"inside");
        ws.write("inner", b"new").unwrap();
        assert_eq!(
            std::fs::read_to_string(ws.path.join("real.txt")).unwrap(),
            "inside"
        );
        assert_eq!(
            std::fs::read_to_string(ws.path.join("inner")).unwrap(),
            "new"
        );
        // A FIFO doesn't hang a read.
        let fifo = ws.path.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .is_ok_and(|s| s.success())
        );
        assert!(
            ws.read("fifo", None)
                .unwrap_err()
                .to_string()
                .contains("isn't a regular file")
        );
    }

    #[test]
    fn forgetting_and_cleaning() {
        let (_dir, w) = ws();
        let a = w.open("old", 7.0).unwrap();
        a.write("f", b"1").unwrap();
        w.forget("old");
        assert!(!a.path.exists());
        let b = w.open("stale", 7.0).unwrap();
        let old = SystemTime::now() - Duration::from_secs(8 * 86400);
        std::fs::File::open(&b.path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(w.etc().unwrap().join("passwd").exists());
        w.clean_old(7.0);
        assert!(!b.path.exists());
        assert!(w.root().join(".etc/passwd").exists());
    }
}
