//! Files in folders an agent can write to, without following anything it planted there.
//!
//! A sandboxed agent can write in several folders the server also reads and writes: its `.pr`
//! folder (pull request requests), agy's own state (`~/.gemini`, `~/.config`, `~/.local`),
//! a pi account's configuration folder, and the project folder. Inside those, the agent can
//! put a symlink where the server expects a file: `.pr/done -> ~/.config`, `settings.json ->
//! ~/.bashrc`, `AGENTS.md -> ~/.ssh/id_ed25519`. The old server followed them, so the agent
//! could write files anywhere the user can, and read any of the user's files into its own
//! instructions. Everything here goes through [`SafeDir`]: a folder opened once, and every name
//! beneath it walked one component at a time with `O_NOFOLLOW`. A symlink anywhere on the way
//! is an error, never followed. A file that isn't a regular file (a FIFO that would hang the
//! server, a device) is refused, and reads have a size cap.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};

/// A folder opened without following symlinks, for working beneath it safely.
#[derive(Debug)]
pub struct SafeDir {
    fd: OwnedFd,
    path: PathBuf,
}

const DIR: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::RDONLY);

fn err(kind: io::ErrorKind, msg: String) -> io::Error {
    io::Error::new(kind, msg)
}

/// The names of a relative path, refusing anything that could leave the folder.
fn parts(rel: &str) -> io::Result<Vec<&OsStr>> {
    let mut out = Vec::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            _ => {
                return Err(err(
                    io::ErrorKind::InvalidInput,
                    format!("{rel}: not a plain relative path"),
                ));
            }
        }
    }
    if out.is_empty() {
        return Err(err(io::ErrorKind::InvalidInput, "an empty path".into()));
    }
    Ok(out)
}

impl SafeDir {
    /// Opens `path`, which must be a folder and not a symlink (its parents are the server's own).
    pub fn open(path: &Path) -> io::Result<SafeDir> {
        let fd = rustix::fs::open(path, DIR, Mode::empty())?;
        Ok(SafeDir {
            fd,
            path: path.to_path_buf(),
        })
    }

    /// As [`SafeDir::open`], making the folder first if it isn't there.
    pub fn open_or_create(path: &Path) -> io::Result<SafeDir> {
        match std::fs::create_dir(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        Self::open(path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A folder beneath this one, made if `create` (each missing component made on the way).
    pub fn subdir(&self, rel: &str, create: bool) -> io::Result<SafeDir> {
        let mut cur = self.fd.try_clone()?;
        let mut path = self.path.clone();
        for name in parts(rel)? {
            if create {
                match rustix::fs::mkdirat(&cur, name, Mode::from_raw_mode(0o755)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            cur = rustix::fs::openat(&cur, name, DIR, Mode::empty())
                .map_err(|e| self.explain(e, rel))?;
            path.push(name);
        }
        Ok(SafeDir { fd: cur, path })
    }

    fn explain(&self, e: rustix::io::Errno, rel: &str) -> io::Error {
        if e == rustix::io::Errno::LOOP || e == rustix::io::Errno::NOTDIR {
            err(
                io::ErrorKind::InvalidInput,
                format!(
                    "{}: a symlink or not a folder on the way, not followed",
                    self.path.join(rel).display()
                ),
            )
        } else {
            e.into()
        }
    }

    /// The folder holding `rel`'s last name, and that name.
    fn parent_of<'a>(&self, rel: &'a str) -> io::Result<(SafeDir, &'a OsStr)> {
        let p = parts(rel)?;
        let (last, dirs) = p.split_last().expect("parts() is never empty");
        if dirs.is_empty() {
            return Ok((
                SafeDir {
                    fd: self.fd.try_clone()?,
                    path: self.path.clone(),
                },
                last,
            ));
        }
        let joined: PathBuf = dirs.iter().collect();
        Ok((self.subdir(&joined.to_string_lossy(), false)?, last))
    }

    /// What `rel` is, without following a symlink there: None when nothing is there.
    pub fn kind(&self, rel: &str) -> io::Result<Option<FileType>> {
        let (dir, name) = match self.parent_of(rel) {
            Ok(x) => x,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        match rustix::fs::statat(&dir.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(Some(FileType::from_raw_mode(st.st_mode))),
            Err(rustix::io::Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Opens a regular file beneath, for reading.
    pub fn open_file(&self, rel: &str) -> io::Result<File> {
        let (dir, name) = self.parent_of(rel)?;
        let fd = rustix::fs::openat(
            &dir.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(|e| self.explain(e, rel))?;
        let st = rustix::fs::fstat(&fd)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err(err(
                io::ErrorKind::InvalidInput,
                format!("{}: not a regular file", self.path.join(rel).display()),
            ));
        }
        Ok(File::from(fd))
    }

    /// A regular file's bytes, up to `cap` (more is an error); None when it isn't there.
    pub fn read(&self, rel: &str, cap: u64) -> io::Result<Option<Vec<u8>>> {
        let f = match self.open_file(rel) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if f.metadata()?.len() > cap {
            return Err(err(
                io::ErrorKind::InvalidData,
                format!("{}: over {cap} bytes", self.path.join(rel).display()),
            ));
        }
        let mut out = Vec::new();
        f.take(cap + 1).read_to_end(&mut out)?;
        if out.len() as u64 > cap {
            return Err(err(
                io::ErrorKind::InvalidData,
                format!("{}: over {cap} bytes", self.path.join(rel).display()),
            ));
        }
        Ok(Some(out))
    }

    pub fn read_string(&self, rel: &str, cap: u64) -> io::Result<Option<String>> {
        Ok(self
            .read(rel, cap)?
            .map(|b| String::from_utf8_lossy(&b).into_owned()))
    }

    /// Replaces `rel` with `data`: written to a new file next to it, then renamed over it, so a
    /// symlink that was there is replaced, not written through.
    pub fn write_atomic(&self, rel: &str, data: &[u8]) -> io::Result<()> {
        let (dir, name) = self.parent_of(rel)?;
        let mut tmp = name.to_os_string();
        tmp.push(format!(".tmp-{}", jardin_core::ids::token_hex(6)));
        let fd = rustix::fs::openat(
            &dir.fd,
            tmp.as_os_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o644),
        )?;
        let mut f = File::from(fd);
        let wrote = f.write_all(data).and_then(|_| f.flush());
        if let Err(e) = wrote {
            let _ = rustix::fs::unlinkat(&dir.fd, tmp.as_os_str(), AtFlags::empty());
            return Err(e);
        }
        rustix::fs::renameat(&dir.fd, tmp.as_os_str(), &dir.fd, name)?;
        Ok(())
    }

    /// Makes an empty file if nothing is there. True when it made one.
    pub fn create_empty(&self, rel: &str) -> io::Result<bool> {
        let (dir, name) = self.parent_of(rel)?;
        match rustix::fs::openat(
            &dir.fd,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o644),
        ) {
            Ok(_) => Ok(true),
            Err(rustix::io::Errno::EXIST) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Removes a file or a symlink (never what a symlink points to). Missing is fine.
    pub fn remove_file(&self, rel: &str) -> io::Result<()> {
        let (dir, name) = self.parent_of(rel)?;
        match rustix::fs::unlinkat(&dir.fd, name, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Removes an empty folder. True when it did.
    pub fn remove_empty_dir(&self, rel: &str) -> bool {
        match self.parent_of(rel) {
            Ok((dir, name)) => rustix::fs::unlinkat(&dir.fd, name, AtFlags::REMOVEDIR).is_ok(),
            Err(_) => false,
        }
    }

    /// The names in this folder with their kinds (symlinks reported as symlinks), sorted.
    pub fn list(&self) -> io::Result<Vec<(String, FileType)>> {
        let mut dir = rustix::fs::Dir::read_from(self.fd.as_fd())?;
        let mut out = Vec::new();
        while let Some(e) = dir.read() {
            let e = e?;
            let name = e.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            out.push((String::from_utf8_lossy(name).into_owned(), e.file_type()));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Copies a regular file beneath (up to `cap` bytes) to `dest`, a path of the server's own.
    pub fn copy_out(&self, rel: &str, dest: &Path, cap: u64) -> io::Result<u64> {
        let f = self.open_file(rel)?;
        if f.metadata()?.len() > cap {
            return Err(err(
                io::ErrorKind::InvalidData,
                format!("{}: over {cap} bytes", self.path.join(rel).display()),
            ));
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)?;
        let n = io::copy(&mut f.take(cap), &mut out)?;
        Ok(n)
    }

    /// Removes `rel` and everything under it, never following a symlink (a symlink is removed
    /// as a link). Missing is fine.
    pub fn remove_tree(&self, rel: &str) -> io::Result<()> {
        match self.kind(rel)? {
            None => Ok(()),
            Some(FileType::Directory) => {
                let d = self.subdir(rel, false)?;
                for (name, kind) in d.list()? {
                    if kind == FileType::Directory {
                        d.remove_tree(&name)?;
                    } else {
                        d.remove_file(&name)?;
                    }
                }
                let (parent, name) = self.parent_of(rel)?;
                rustix::fs::unlinkat(&parent.fd, name, AtFlags::REMOVEDIR)?;
                Ok(())
            }
            Some(_) => self.remove_file(rel),
        }
    }

    /// Copies `rel` (a file, or a folder and everything in it) to `dst_rel` beneath `dst`,
    /// replacing what's there. Neither side's symlinks are followed: symlinks and special files
    /// in the source are left out (logged), each file is capped at `cap` bytes. Returns how many
    /// files were copied. Missing `rel` copies nothing.
    pub fn copy_tree(
        &self,
        rel: &str,
        dst: &SafeDir,
        dst_rel: &str,
        cap: u64,
    ) -> io::Result<usize> {
        match self.kind(rel)? {
            None => Ok(0),
            Some(FileType::RegularFile) => {
                let data = self.read(rel, cap)?.unwrap_or_default();
                if let Some(parent) = Path::new(dst_rel)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                {
                    dst.subdir(&parent.to_string_lossy(), true)?;
                }
                if dst.kind(dst_rel)? == Some(FileType::Directory) {
                    dst.remove_tree(dst_rel)?;
                }
                dst.write_atomic(dst_rel, &data)?;
                Ok(1)
            }
            Some(FileType::Directory) => {
                if matches!(dst.kind(dst_rel)?, Some(k) if k != FileType::Directory) {
                    dst.remove_file(dst_rel)?;
                }
                dst.subdir(dst_rel, true)?;
                let src = self.subdir(rel, false)?;
                let mut n = 0;
                for (name, _) in src.list()? {
                    n += self.copy_tree(
                        &format!("{rel}/{name}"),
                        dst,
                        &format!("{dst_rel}/{name}"),
                        cap,
                    )?;
                }
                Ok(n)
            }
            Some(kind) => {
                tracing::warn!(path = %self.display(rel).display(), ?kind, "not copied: not a regular file or folder");
                Ok(0)
            }
        }
    }

    /// The path of `rel` beneath, for messages and for tools that need a path; only after its
    /// components were checked with [`SafeDir::kind`] or opened through this folder.
    pub fn display(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

/// Whether `name` is a plain file name (no `/`, not `.` or `..`, no NUL).
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.as_bytes().iter().any(|b| *b == b'/' || *b == 0)
        && OsStr::new(name).as_bytes().len() <= 255
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn reads_and_writes_beneath() {
        let t = tempfile::tempdir().unwrap();
        let d = SafeDir::open(t.path()).unwrap();
        let sub = d.subdir("a/b", true).unwrap();
        sub.write_atomic("x.json", b"{}").unwrap();
        assert_eq!(d.read("a/b/x.json", 10).unwrap().unwrap(), b"{}");
        assert_eq!(d.read("a/b/missing", 10).unwrap(), None);
        assert!(d.read("a/b/x.json", 1).is_err(), "over the cap");
        assert_eq!(d.kind("a/b/x.json").unwrap(), Some(FileType::RegularFile));
        assert_eq!(d.kind("nothing/here").unwrap(), None);
        assert!(d.create_empty("e").unwrap());
        assert!(!d.create_empty("e").unwrap());
        d.remove_file("e").unwrap();
        assert!(d.list().unwrap().iter().any(|(n, _)| n == "a"));
        assert!(parts("../x").is_err() && parts("/etc/passwd").is_err());
    }

    #[test]
    fn never_follows_a_symlink() {
        let t = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), b"key").unwrap();
        let d = SafeDir::open(t.path()).unwrap();
        // A symlinked folder on the way: not walked into, for reading or writing.
        symlink(outside.path(), t.path().join("done")).unwrap();
        assert!(d.read("done/secret", 100).is_err());
        assert!(d.write_atomic("done/planted.json", b"x").is_err());
        assert!(!outside.path().join("planted.json").exists());
        assert!(d.subdir("done", true).is_err());
        // A symlinked file: not read, and a write replaces the link instead of writing through it.
        symlink(outside.path().join("secret"), t.path().join("status.json")).unwrap();
        assert!(d.read("status.json", 100).is_err());
        d.write_atomic("status.json", b"[]").unwrap();
        assert_eq!(
            std::fs::read(outside.path().join("secret")).unwrap(),
            b"key"
        );
        assert_eq!(std::fs::read(t.path().join("status.json")).unwrap(), b"[]");
        // Removing a symlink removes the link only.
        symlink(outside.path().join("secret"), t.path().join("l")).unwrap();
        d.remove_file("l").unwrap();
        assert!(outside.path().join("secret").exists());
    }

    #[test]
    fn copies_trees_without_following_links() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("id_ed25519"), b"private").unwrap();
        std::fs::create_dir_all(src.path().join("state/keyrings")).unwrap();
        std::fs::write(src.path().join("state/keyrings/login.keyring"), b"k").unwrap();
        symlink(
            outside.path().join("id_ed25519"),
            src.path().join("state/jetski_state.pbtxt"),
        )
        .unwrap();
        let s = SafeDir::open(src.path()).unwrap();
        let d = SafeDir::open(dst.path()).unwrap();
        assert_eq!(s.copy_tree("state", &d, "copy", 1 << 20).unwrap(), 1);
        assert_eq!(
            std::fs::read(dst.path().join("copy/keyrings/login.keyring")).unwrap(),
            b"k"
        );
        assert!(
            !dst.path().join("copy/jetski_state.pbtxt").exists(),
            "a symlink in the source isn't copied"
        );
        // A destination folder the agent swapped for a symlink isn't written through.
        symlink(outside.path(), dst.path().join("swapped")).unwrap();
        assert!(s.copy_tree("state", &d, "swapped/x", 1 << 20).is_err());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
        d.remove_tree("copy").unwrap();
        d.remove_tree("swapped").unwrap();
        assert!(
            outside.path().join("id_ed25519").exists(),
            "removing a symlink leaves its target"
        );
    }

    #[test]
    fn a_fifo_is_refused_not_waited_on() {
        let t = tempfile::tempdir().unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            t.path().join("fifo"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let d = SafeDir::open(t.path()).unwrap();
        assert!(d.read("fifo", 10).is_err());
    }
}
