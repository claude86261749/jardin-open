//! Per-sandbox cgroup v2 isolation and OOM priority.
//!
//! When the server runs inside a delegated systemd service with `DelegateSubgroup=` (for example
//! `/jardin.slice/jardin.service/server`), its parent cgroup (`/jardin.slice/jardin.service`) is
//! writable and holds no direct processes. Each sandbox gets a child cgroup of its own
//! (`session-<id>-<seq>` or `tool-<id>-<seq>`) with `memory.oom.group = 1` and its processes set
//! to `oom_score_adj = 1000`.
//!
//! Under memory pressure on `jardin.slice`, the kernel picks a sandbox process first (1000 >
//! Firefox > server) and kills that single sandbox's entire cgroup atomically — without leniency,
//! without leaving orphan workers behind, and without bringing down other sandboxes, Firefox, or
//! Jardin itself.

use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Maximum Linux OOM score adjustment: sandboxes are always killed first when memory runs out.
pub const SANDBOX_OOM_SCORE_ADJ: i32 = 1000;

/// Best-effort memory reclaim protection (`memory.low`) applied to the server's own subgroup so
/// memory pressure from sandboxes does not thrash `jardin-serve` before killing a sandbox.
const SERVER_MEMORY_LOW_BYTES: u64 = 256 * 1024 * 1024;

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Sets `oom_score_adj` on `pid` (Linux only; best-effort no-op elsewhere).
///
/// Only call this with a child process PID — never on the server's own PID, because
/// `oom_score_adj` is process-wide.
pub fn set_oom_score_adj(pid: u32, score: i32) {
    #[cfg(target_os = "linux")]
    {
        let _ = fs::write(format!("/proc/{pid}/oom_score_adj"), format!("{score}\n"));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pid, score);
    }
}

/// Extracts the cgroup v2 path from `/proc/<pid>/cgroup` (the `0::` hierarchy line).
pub fn parse_cgroup_v2_path(content: &str) -> Option<&str> {
    content
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// Returns true when a cgroup's `memory.events` file records at least one kernel OOM kill.
pub fn parse_memory_events_oom(content: &str) -> bool {
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        if (key == "oom_kill" || key == "oom_group_kill") && val > 0 {
            return true;
        }
    }
    false
}

fn sanitize_component(s: &str, max_len: usize) -> String {
    let mut out: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(max_len)
        .collect();
    if out.is_empty() {
        out.push('x');
    }
    out
}

#[derive(Debug)]
struct DelegatedRoot {
    parent_dir: PathBuf,
}

impl DelegatedRoot {
    fn global() -> Option<&'static Self> {
        static ROOT: OnceLock<Option<DelegatedRoot>> = OnceLock::new();
        ROOT.get_or_init(|| {
            #[cfg(target_os = "linux")]
            {
                let content = fs::read_to_string("/proc/self/cgroup").ok()?;
                let path = parse_cgroup_v2_path(&content)?;
                let discovered = Self::discover_in(Path::new("/sys/fs/cgroup"), path);
                if let Some(ref root) = discovered {
                    tracing::info!(
                        cgroup = %root.parent_dir.display(),
                        "delegated cgroup active; sandboxes will run in isolated OOM groups"
                    );
                } else {
                    tracing::debug!(
                        cgroup = path,
                        "no writable delegated cgroup parent; sandboxes will still use oom_score_adj=1000"
                    );
                }
                discovered
            }
            #[cfg(not(target_os = "linux"))]
            {
                None
            }
        })
        .as_ref()
    }

    fn discover_in(cgroup_root: &Path, self_cg_path: &str) -> Option<Self> {
        let rel = self_cg_path.trim().strip_prefix('/')?;
        if rel.is_empty() {
            return None;
        }
        let self_dir = cgroup_root.join(rel);
        let parent_dir = self_dir.parent()?.to_path_buf();
        if parent_dir == cgroup_root {
            return None;
        }
        let parent_name = parent_dir.file_name()?.to_str()?;
        // Never treat a systemd slice as a delegated parent: only a service/scope unit that
        // placed us in a DelegateSubgroup (e.g. jardin.service/server).
        if parent_name.ends_with(".slice") {
            return None;
        }

        let subtree_ctrl = parent_dir.join("cgroup.subtree_control");
        let existing = fs::read_to_string(&subtree_ctrl).ok()?;
        let has_memory = existing.split_whitespace().any(|c| c == "memory");
        if !has_memory {
            fs::write(&subtree_ctrl, "+memory\n").ok()?;
        } else {
            // Confirm the delegated parent is actually writable (e.g. not mounted read-only).
            OpenOptions::new().write(true).open(&subtree_ctrl).ok()?;
        }
        if let Ok(avail) = fs::read_to_string(parent_dir.join("cgroup.controllers")) {
            let has_pids = existing.split_whitespace().any(|c| c == "pids");
            if !has_pids && avail.split_whitespace().any(|c| c == "pids") {
                let _ = fs::write(&subtree_ctrl, "+pids\n");
            }
        }

        // Protect the server's own subgroup from memory reclaim when sandboxes pressure the slice.
        let server_low = self_dir.join("memory.low");
        if fs::read_to_string(&server_low)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            == Some(0)
        {
            let _ = fs::write(&server_low, format!("{SERVER_MEMORY_LOW_BYTES}\n"));
        }

        // Sweep any stale empty sandbox cgroups left behind by an earlier server run.
        if let Ok(entries) = fs::read_dir(&parent_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(s) = name.to_str() else { continue };
                if s.starts_with("session-") || s.starts_with("tool-") {
                    let _ = fs::remove_dir(entry.path());
                }
            }
        }

        Some(Self { parent_dir })
    }
}

/// A dedicated cgroup v2 directory for a single sandbox, configured with `memory.oom.group = 1`
/// so an OOM kill terminates the entire sandbox atomically without touching sibling sandboxes or
/// the server.
#[derive(Debug)]
pub struct SandboxCgroup {
    dir: PathBuf,
}

impl SandboxCgroup {
    /// Creates a new sandbox cgroup under the server's delegated parent, if available.
    pub fn create(prefix: &str, id: &str, memory_max_bytes: Option<u64>) -> Option<Self> {
        let root = DelegatedRoot::global()?;
        Self::create_in(&root.parent_dir, prefix, id, memory_max_bytes)
    }

    fn create_in(
        parent_dir: &Path,
        prefix: &str,
        id: &str,
        memory_max_bytes: Option<u64>,
    ) -> Option<Self> {
        let safe_prefix = sanitize_component(prefix, 16);
        let safe_id = sanitize_component(id, 32);
        let mut dir = None;
        for _ in 0..64 {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
            let candidate = parent_dir.join(format!("{safe_prefix}-{safe_id}-{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    dir = Some(candidate);
                    break;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    tracing::debug!(
                        cgroup = %candidate.display(),
                        error = %e,
                        "could not create sandbox cgroup"
                    );
                    return None;
                }
            }
        }
        let dir = dir?;

        // Atomic whole-sandbox OOM killing: if any process in this sandbox is selected, kill
        // every process in this sandbox cgroup together.
        if let Err(e) = fs::write(dir.join("memory.oom.group"), "1\n") {
            tracing::warn!(
                cgroup = %dir.display(),
                error = %e,
                "could not enable memory.oom.group on sandbox cgroup"
            );
        }
        // Zero reclaim protection: sandboxes yield memory before the server or browser.
        let _ = fs::write(dir.join("memory.low"), "0\n");

        if let Some(bytes) = memory_max_bytes {
            let _ = fs::write(dir.join("memory.max"), format!("{bytes}\n"));
            let _ = fs::write(dir.join("memory.swap.max"), "0\n");
        }

        Some(Self { dir })
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Moves `pid` into this sandbox cgroup.
    pub fn add_pid(&self, pid: u32) -> std::io::Result<()> {
        fs::write(self.dir.join("cgroup.procs"), format!("{pid}\n"))
    }

    /// Returns true if the kernel OOM killer killed processes in this sandbox cgroup.
    pub fn oom_killed(&self) -> bool {
        fs::read_to_string(self.dir.join("memory.events"))
            .map(|s| parse_memory_events_oom(&s))
            .unwrap_or(false)
    }

    /// Sends `SIGKILL` to every process in this sandbox cgroup via `cgroup.kill`.
    pub fn kill_all(&self) {
        let _ = fs::write(self.dir.join("cgroup.kill"), "1\n");
    }

    /// Kills any remaining processes in the cgroup and removes its directory.
    pub fn cleanup(&self) {
        if !self.dir.exists() {
            return;
        }
        self.kill_all();
        for attempt in 0..20 {
            match fs::remove_dir(&self.dir) {
                Ok(()) => return,
                Err(e) if e.kind() == ErrorKind::NotFound => return,
                Err(_) if attempt < 19 => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => return,
            }
        }
    }
}

impl Drop for SandboxCgroup {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cgroup_v2_path() {
        assert_eq!(
            parse_cgroup_v2_path("0::/jardin.slice/jardin.service/server\n"),
            Some("/jardin.slice/jardin.service/server")
        );
        assert_eq!(
            parse_cgroup_v2_path("1:name=systemd:/foo\n0::/jardin.slice/jardin.service\n"),
            Some("/jardin.slice/jardin.service")
        );
        assert_eq!(parse_cgroup_v2_path("0::\n"), None);
        assert_eq!(parse_cgroup_v2_path(""), None);
    }

    #[test]
    fn detects_oom_kill_in_memory_events() {
        assert!(!parse_memory_events_oom(
            "low 0\nhigh 0\nmax 12\noom 0\noom_kill 0\noom_group_kill 0\n"
        ));
        assert!(parse_memory_events_oom(
            "low 0\nhigh 0\nmax 12\noom 1\noom_kill 3\noom_group_kill 0\n"
        ));
        assert!(parse_memory_events_oom(
            "low 0\nhigh 0\nmax 12\noom 1\noom_kill 0\noom_group_kill 1\n"
        ));
    }

    #[test]
    fn discovers_delegated_root_and_creates_oom_group_sandbox() {
        let tmp = tempfile::tempdir().unwrap();
        let cg_root = tmp.path();
        let service_dir = cg_root.join("jardin.slice/jardin.service");
        let server_dir = service_dir.join("server");
        fs::create_dir_all(&server_dir).unwrap();
        fs::write(service_dir.join("cgroup.controllers"), "cpu io memory pids\n").unwrap();
        fs::write(service_dir.join("cgroup.subtree_control"), "").unwrap();
        fs::write(server_dir.join("memory.low"), "0\n").unwrap();
        // A stale empty session directory should be swept on discovery.
        let stale = service_dir.join("session-old-1");
        fs::create_dir(&stale).unwrap();

        let root = DelegatedRoot::discover_in(cg_root, "/jardin.slice/jardin.service/server")
            .expect("delegated root discovered");
        assert_eq!(root.parent_dir, service_dir);
        assert!(!stale.exists(), "stale empty sandbox cgroup should be swept");
        assert_eq!(
            fs::read_to_string(server_dir.join("memory.low")).unwrap(),
            format!("{SERVER_MEMORY_LOW_BYTES}\n")
        );

        let sb = SandboxCgroup::create_in(&root.parent_dir, "session", "abc/123", Some(1024))
            .expect("sandbox cgroup created");
        assert!(sb.path().exists());
        assert_eq!(
            fs::read_to_string(sb.path().join("memory.oom.group")).unwrap(),
            "1\n"
        );
        assert_eq!(
            fs::read_to_string(sb.path().join("memory.low")).unwrap(),
            "0\n"
        );
        assert_eq!(
            fs::read_to_string(sb.path().join("memory.max")).unwrap(),
            "1024\n"
        );
        assert_eq!(
            fs::read_to_string(sb.path().join("memory.swap.max")).unwrap(),
            "0\n"
        );

        sb.add_pid(4242).unwrap();
        assert_eq!(
            fs::read_to_string(sb.path().join("cgroup.procs")).unwrap(),
            "4242\n"
        );
        assert!(!sb.oom_killed());
        fs::write(sb.path().join("memory.events"), "oom_kill 1\noom_group_kill 1\n").unwrap();
        assert!(sb.oom_killed());

        let path = sb.path().to_path_buf();
        sb.kill_all();
        assert_eq!(fs::read_to_string(path.join("cgroup.kill")).unwrap(), "1\n");
        drop(sb);
        // Directory has mock files inside so remove_dir cannot delete non-empty dir in tmpfs,
        // whereas in real cgroupfs pseudo-files vanish and remove_dir removes the cgroup.
        assert!(path.exists());
    }

    #[test]
    fn refuses_slice_as_delegated_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let cg_root = tmp.path();
        let slice_dir = cg_root.join("jardin.slice");
        let service_dir = slice_dir.join("jardin.service");
        fs::create_dir_all(&service_dir).unwrap();
        fs::write(slice_dir.join("cgroup.subtree_control"), "memory\n").unwrap();

        assert!(
            DelegatedRoot::discover_in(cg_root, "/jardin.slice/jardin.service").is_none(),
            "must never treat a .slice as a delegated parent"
        );
    }
}
