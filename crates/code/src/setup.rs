//! A session's folders, mounts and the files the server writes for its agent: the instructions
//! (GEMINI.md for agy, AGENTS.md for pi), agy's settings (the trusted folder, its own terminal
//! sandbox off, Colab's MCP server and its allow rule), and what the sandbox mounts where.
//!
//! The project folder and the agent's own state are writable from inside the sandbox, so every
//! file here is read and written through [`SafeDir`]: a symlink the agent left where one of these
//! files goes is refused or replaced, never followed.

use std::path::{Path, PathBuf};

use jardin_core::{ApiError, ApiResult};
use serde_json::{Map, Value, json};

use crate::consts::{
    AGY_MCP_SCRIPT, COLAB_ALLOW, COLAB_MCP, COLAB_TOKEN_MCP, DRIVE_ALLOW, DRIVE_MCP,
    GITHUB_INSTRUCTIONS, GLOBAL_INSTRUCTIONS, INSTRUCTIONS, LEGACY_TOP, PROJECT_NOTES, PROJECT_TOP,
    SESSIONS_ALLOW, SESSIONS_HOOK_NAME, SESSIONS_MCP,
};
use crate::db::SessionRow;
use crate::fsx::SafeDir;

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::bad_request(e.to_string())
}

pub fn instructions_file(agent: &str) -> &'static str {
    if agent == "pi" {
        "AGENTS.md"
    } else {
        "GEMINI.md"
    }
}

/// The text of a session's instructions file: factual workspace/session details, then the global
/// system instructions setting when it has text, then the project's own notes.
pub fn instructions(
    row: &SessionRow,
    project: Option<(&str, &str, &Path)>,
    global: &str,
) -> String {
    let lines = if row.repos.is_empty() {
        "- (none yet)".to_string()
    } else {
        row.repos
            .iter()
            .map(|r| format!("- `{}/`: on `{}`, from `{}`", r.name, r.branch, r.base))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut notes = String::new();
    let top = match project {
        Some((name, about, path)) => {
            let own = SafeDir::open(path)
                .ok()
                .and_then(|d| {
                    d.read_string(instructions_file(&row.agent), 1 << 20)
                        .ok()
                        .flatten()
                })
                .map(|t| t.trim().to_string())
                .unwrap_or_default();
            if !own.is_empty() {
                let text: String = own.chars().take(20000).collect();
                notes = PROJECT_NOTES
                    .replace("{file}", instructions_file(&row.agent))
                    .replace("{text}", &text);
            }
            PROJECT_TOP
                .replace("{name}", name)
                .replace(
                    "{about}",
                    &if about.is_empty() {
                        String::new()
                    } else {
                        format!(" ({about})")
                    },
                )
                .replace("{path}", &path.to_string_lossy())
                .replace("{repos}", &lines)
        }
        None => LEGACY_TOP.replace("{repos}", &lines),
    };
    let git = if row.repos.is_empty() {
        "No repositories are attached. Pushing and pull requests aren't available.\n"
    } else if row.github {
        GITHUB_INSTRUCTIONS
    } else {
        "GitHub is off: commits stay local in the attached repositories; pushing and pull requests aren't available.\n"
    };
    let global = if global.trim().is_empty() {
        String::new()
    } else {
        GLOBAL_INSTRUCTIONS.replace("{text}", global.trim())
    };
    INSTRUCTIONS
        .replace("{git}", git)
        .replace("{top}", &top)
        .replace("{global}", &global)
        .replace("{notes}", &notes)
}

/// The GitHub `owner/repo` of a project's direct clone, when its `.git` is a real directory.
pub fn clone_slug(dir: &SafeDir, path: &Path) -> Option<String> {
    if dir.kind(".git").ok()? != Some(rustix::fs::FileType::Directory) {
        return None;
    }
    jardin_github::git::repo_origin(path).and_then(|url| jardin_github::git::parse_github(&url))
}

/// What a project session's sandbox mounts, in order (mode, folder, where): the project folder,
/// writable, as its working folder; in it each repository's folder is the session's own clone,
/// and the instructions file is the session's (read only). Only overlay the matching project
/// clone or an empty legacy mount point; never hide an unrelated nonempty directory.
pub fn mounts(
    row: &SessionRow,
    project_dir: &Path,
    workspace: &Path,
) -> ApiResult<Vec<(String, String, String)>> {
    if !project_dir.is_dir() {
        tracing::warn!(project = %project_dir.display(), "the project's folder was gone; made again, empty");
        std::fs::create_dir_all(project_dir)?;
    }
    let p = SafeDir::open(project_dir).map_err(bad)?;
    let mut out = vec![(
        "rw".to_string(),
        path_str(project_dir),
        path_str(project_dir),
    )];
    for r in &row.repos {
        let dest = project_dir.join(&r.name);
        match p.kind(&r.name).map_err(bad)? {
            None => {
                p.subdir(&r.name, true).map_err(bad)?;
            }
            Some(rustix::fs::FileType::Directory) => {
                let dir = p.subdir(&r.name, false).map_err(bad)?;
                let matching_clone = clone_slug(&dir, &dest).is_some_and(|slug| {
                    // Sessions made before `slug` was stored have only the repository's
                    // name. The clone's own GitHub origin is then its identity; never let
                    // an unrelated directory hide behind an empty slug.
                    r.slug.is_empty() || slug.eq_ignore_ascii_case(&r.slug)
                });
                if !matching_clone && !dir.list().map_err(bad)?.is_empty() {
                    return Err(ApiError::bad_request(format!(
                        "The nonempty folder {0} isn't the expected GitHub clone. Check its origin or move it ({1})",
                        r.name,
                        dest.display()
                    )));
                }
            }
            Some(_) => {
                return Err(ApiError::bad_request(format!(
                    "The project folder has a file named {0}, where the repository {0} goes: move or rename it ({1})",
                    r.name,
                    dest.display()
                )));
            }
        }
        out.push((
            "rw".into(),
            path_str(&workspace.join(&r.name)),
            path_str(&dest),
        ));
    }
    let name = instructions_file(&row.agent);
    match p.kind(name).map_err(bad)? {
        None => {
            p.create_empty(name).map_err(bad)?;
        }
        Some(rustix::fs::FileType::RegularFile) => {}
        Some(_) => {
            return Err(ApiError::bad_request(format!(
                "The project folder's {name} isn't a file: move it ({})",
                project_dir.join(name).display()
            )));
        }
    }
    out.push((
        "ro".into(),
        path_str(&workspace.join(name)),
        path_str(&project_dir.join(name)),
    ));
    for (_, a, b) in &out {
        if a.contains(['\t', '\n']) || b.contains(['\t', '\n']) {
            return Err(ApiError::bad_request(format!(
                "A path the sandbox would mount has a tab or a line break in it: {a:?}"
            )));
        }
    }
    Ok(out)
}

/// After a project session: the mount points it needed, if empty and no other running session
/// of the project uses them; the empty instructions files too when no other session runs there.
pub fn tidy_project(row: &SessionRow, project_dir: &Path, used: &[String], others: bool) {
    let Ok(p) = SafeDir::open(project_dir) else {
        return;
    };
    for r in &row.repos {
        if !used.contains(&r.name) {
            p.remove_empty_dir(&r.name);
        }
    }
    if !others {
        for name in ["GEMINI.md", "AGENTS.md"] {
            if p.read(name, 1).ok().flatten().is_some_and(|b| b.is_empty()) {
                let _ = p.remove_file(name);
            }
        }
    }
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

// ------------------------------------------------------------ agy's own settings

const AGY_SETTINGS: &str = "gemini/antigravity-cli/settings.json";
const AGY_MCP: &str = "gemini/config/mcp_config.json";
const AGY_HOOKS: &str = "gemini/config/hooks.json";

fn read_json(dir: &SafeDir, rel: &str) -> Map<String, Value> {
    dir.read(rel, 4 << 20)
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_json(dir: &SafeDir, rel: &str, v: &Map<String, Value>, newline: bool) -> ApiResult<()> {
    if let Some(parent) = Path::new(rel)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        dir.subdir(&parent.to_string_lossy(), true).map_err(bad)?;
    }
    let mut text = serde_json::to_string_pretty(v)?;
    if newline {
        text.push('\n');
    }
    dir.write_atomic(rel, text.as_bytes()).map_err(bad)
}

/// agy asks whether to trust a folder the first time: the session's own working folder is. And
/// agy's own terminal sandbox is off: agy as a whole already runs in ours (bubblewrap, the
/// guard), and agy's can't start in it ("connecting to sandbox server"), so commands failed.
pub fn trust(state: &SafeDir, cwd: &Path) -> ApiResult<()> {
    let mut s = read_json(state, AGY_SETTINGS);
    let mut trusted: Vec<String> = s
        .get("trustedWorkspaces")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    trusted.push(path_str(cwd));
    trusted.sort();
    trusted.dedup();
    s.insert("trustedWorkspaces".into(), json!(trusted));
    s.insert("enableTerminalSandbox".into(), false.into());
    write_json(state, AGY_SETTINGS, &s, false)
}

/// Google's Colab MCP while the session has Colab access (in agy's own MCP config), and its
/// allow rule; both taken out again without it. Other servers and rules are left alone.
pub fn mcp_config(state: &SafeDir, workspace: &SafeDir, colab: bool) -> ApiResult<()> {
    agy_mcp_and_hooks(state, workspace, colab, false, false, false)
}

/// Manages agy's MCP servers (`colab`, `drive`, `sessions`), their permission allow rules, and
/// the `PreInvocation` hook that injects messages from connected sessions mid-turn.
/// Leaves unrelated servers, rules, and hooks intact.
pub fn agy_mcp_and_hooks(
    state: &SafeDir,
    workspace: &SafeDir,
    colab: bool,
    colab_via_google: bool,
    drive: bool,
    sessions: bool,
) -> ApiResult<()> {
    let colab_spec = if colab {
        Some(if colab_via_google {
            COLAB_TOKEN_MCP
        } else {
            COLAB_MCP
        })
    } else {
        None
    };
    let entries = [
        ("colab", colab_spec),
        ("drive", drive.then_some(DRIVE_MCP)),
        ("sessions", sessions.then_some(SESSIONS_MCP)),
    ];
    mcp_entries(state, AGY_MCP, &entries)?;
    // Where an earlier version put Colab's MCP, which agy doesn't read: taken out again.
    if workspace
        .kind(".agents/mcp_config.json")
        .map_err(bad)?
        .is_some()
    {
        mcp_entries(workspace, ".agents/mcp_config.json", &[("colab", None)])?;
    }
    mcp_allow_all(state, colab, drive, sessions)?;
    hooks_entry(state, sessions)
}

fn mcp_entries(dir: &SafeDir, rel: &str, entries: &[(&str, Option<&str>)]) -> ApiResult<()> {
    let mut cfg = match dir.read(rel, 4 << 20) {
        Ok(None) => Map::new(),
        Ok(Some(b)) if b.iter().all(u8::is_ascii_whitespace) => Map::new(),
        Ok(Some(b)) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(o)) if o.get("mcpServers").is_none_or(Value::is_object) => o,
            _ => {
                tracing::warn!(file = rel, "isn't an mcp_config; Jardin MCP entries left as they are");
                return Ok(());
            }
        },
        Err(e) => {
            tracing::warn!(file = rel, error = %e, "isn't readable; Jardin MCP entries left as they are");
            return Ok(());
        }
    };
    let mut changed = false;
    {
        let servers = cfg
            .entry("mcpServers")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("checked above");
        for (name, spec) in entries {
            match spec {
                Some(raw) => {
                    let val: Value = serde_json::from_str(raw).expect("MCP spec is JSON");
                    if servers.get(*name) != Some(&val) {
                        servers.insert((*name).into(), val);
                        changed = true;
                    }
                }
                None => {
                    if servers.remove(*name).is_some() {
                        changed = true;
                    }
                }
            }
        }
    }
    if !changed {
        return Ok(());
    }
    write_json(dir, rel, &cfg, true)
}

fn mcp_allow_all(state: &SafeDir, colab: bool, drive: bool, sessions: bool) -> ApiResult<()> {
    let managed = [COLAB_ALLOW, DRIVE_ALLOW, SESSIONS_ALLOW];
    let mut s = read_json(state, AGY_SETTINGS);
    let mut perms = s
        .get("permissions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut allow: Vec<Value> = perms
        .get("allow")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| !r.as_str().is_some_and(|s| managed.contains(&s)))
        .collect();
    if colab {
        allow.push(COLAB_ALLOW.into());
    }
    if drive {
        allow.push(DRIVE_ALLOW.into());
    }
    if sessions {
        allow.push(SESSIONS_ALLOW.into());
    }
    if allow.is_empty() {
        perms.remove("allow");
    } else {
        perms.insert("allow".into(), Value::Array(allow));
    }
    if perms.is_empty() {
        s.remove("permissions");
    } else {
        s.insert("permissions".into(), Value::Object(perms));
    }
    write_json(state, AGY_SETTINGS, &s, false)
}

fn hooks_entry(state: &SafeDir, sessions: bool) -> ApiResult<()> {
    let mut cfg = match state.read(AGY_HOOKS, 4 << 20) {
        Ok(None) => Map::new(),
        Ok(Some(b)) if b.iter().all(u8::is_ascii_whitespace) => Map::new(),
        Ok(Some(b)) => match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(o)) => o,
            _ => {
                tracing::warn!(file = AGY_HOOKS, "isn't a hooks.json object; left as it is");
                return Ok(());
            }
        },
        Err(e) => {
            tracing::warn!(file = AGY_HOOKS, error = %e, "isn't readable; left as it is");
            return Ok(());
        }
    };
    let want = json!({
        "PreInvocation": [
            {
                "type": "command",
                "command": format!("python3 {AGY_MCP_SCRIPT} hook"),
                "timeout": 10
            }
        ]
    });
    let changed = if sessions {
        if cfg.get(SESSIONS_HOOK_NAME) == Some(&want) {
            false
        } else {
            cfg.insert(SESSIONS_HOOK_NAME.into(), want);
            true
        }
    } else {
        cfg.remove(SESSIONS_HOOK_NAME).is_some()
    };
    if !changed {
        return Ok(());
    }
    write_json(state, AGY_HOOKS, &cfg, true)
}

// ------------------------------------------------------------ images in the chat view

/// An image the agent put in its reply (Markdown `![...](path)`): a file in the session's
/// working folder (relative to it, absolute, or file://), where a repository's folder is the
/// session's own clone. Read beneath that folder without following symlinks. Returns the
/// bytes and the type they're sent as.
pub fn image(
    row: &SessionRow,
    cwd: &Path,
    workspace: &Path,
    path: &str,
) -> ApiResult<(Vec<u8>, &'static str)> {
    let mut p = path.trim().to_string();
    if let Some(rest) = p.strip_prefix("file://") {
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        p = percent_encoding::percent_decode_str(rest)
            .decode_utf8_lossy()
            .into_owned();
    }
    if p.is_empty() || p.contains('\0') {
        return Err(ApiError::bad_request("No image path"));
    }
    let seen = normalise(&if p.starts_with('/') {
        PathBuf::from(&p)
    } else {
        cwd.join(&p)
    });
    let what = if row.project.is_some() {
        "project folder"
    } else {
        "workspace"
    };
    let refuse = || ApiError::bad_request(format!("Only images in the session's {what} are shown"));
    let rel = seen.strip_prefix(cwd).map_err(|_| refuse())?.to_path_buf();
    let first = rel
        .components()
        .next()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default();
    let (base, rel) = if row.project.is_some() && row.repos.iter().any(|r| r.name == first) {
        (
            workspace.join(&first),
            rel.strip_prefix(&first)
                .map(Path::to_path_buf)
                .unwrap_or_default(),
        )
    } else {
        (cwd.to_path_buf(), rel)
    };
    if rel.as_os_str().is_empty() {
        return Err(refuse());
    }
    let ext = rel
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let name = rel
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let kind = crate::consts::IMAGE_TYPES
        .iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, k)| *k)
        .ok_or_else(|| ApiError::bad_request(format!("{name} isn't an image this view shows")))?;
    let dir = SafeDir::open(&base).map_err(|_| ApiError::not_found(path.to_string()))?;
    let rel_s = rel.to_string_lossy();
    match dir.kind(&rel_s) {
        Ok(Some(rustix::fs::FileType::RegularFile)) => {}
        Ok(None) => return Err(ApiError::not_found(path.to_string())),
        Ok(Some(_)) | Err(_) => return Err(refuse()),
    }
    match dir.read(&rel_s, crate::consts::IMAGE_MAX) {
        Ok(Some(b)) => Ok((b, kind)),
        Ok(None) => Err(ApiError::not_found(path.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            Err(ApiError::bad_request(format!(
                "{name} is over {} MB",
                crate::consts::IMAGE_MAX / 1024 / 1024
            )))
        }
        Err(_) => Err(refuse()),
    }
}

/// A file the agent linked in its reply (Markdown `[name](path)`): any regular file in the
/// session's working folder (relative to it, absolute, or file://), where a repository's folder is
/// the session's own clone. Opens it beneath that folder without following symlinks.
pub fn session_file(
    row: &SessionRow,
    cwd: &Path,
    workspace: &Path,
    path: &str,
) -> ApiResult<(std::fs::File, u64, String)> {
    let mut p = path.trim().to_string();
    if let Some(rest) = p.strip_prefix("file://") {
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        p = percent_encoding::percent_decode_str(rest)
            .decode_utf8_lossy()
            .into_owned();
    }
    if p.is_empty() || p.contains('\0') {
        return Err(ApiError::bad_request("No file path"));
    }
    let seen = normalise(&if p.starts_with('/') {
        PathBuf::from(&p)
    } else {
        cwd.join(&p)
    });
    let what = if row.project.is_some() {
        "project folder"
    } else {
        "workspace"
    };
    let refuse = || ApiError::bad_request(format!("Only files in the session's {what} can be downloaded"));
    let rel = seen.strip_prefix(cwd).map_err(|_| refuse())?.to_path_buf();
    let first = rel
        .components()
        .next()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_default();
    let (base, rel) = if row.project.is_some() && row.repos.iter().any(|r| r.name == first) {
        (
            workspace.join(&first),
            rel.strip_prefix(&first)
                .map(Path::to_path_buf)
                .unwrap_or_default(),
        )
    } else {
        (cwd.to_path_buf(), rel)
    };
    if rel.as_os_str().is_empty() {
        return Err(refuse());
    }
    let name = rel
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = SafeDir::open(&base).map_err(|_| ApiError::not_found(path.to_string()))?;
    let rel_s = rel.to_string_lossy();
    match dir.kind(&rel_s) {
        Ok(Some(rustix::fs::FileType::RegularFile)) => {}
        Ok(None) => return Err(ApiError::not_found(path.to_string())),
        Ok(Some(_)) | Err(_) => return Err(refuse()),
    }
    let file = dir.open_file(&rel_s).map_err(|_| refuse())?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((file, size, name))
}

/// `a/./b/../c` as `a/c`, without touching the disk (os.path.normpath).
fn normalise(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

// ------------------------------------------------------------ what a session runs with

/// What a session runs with, shown in its top bar ("Runs with"): the choices made for it in
/// advance, so none of them is a hidden one. `drive_access`: what the Drive sign-in allows now
/// (`full`, `read-only`, ...), for a pi session with Drive on. `links`: the sessions you
/// connected it to (peers.rs). `exa`, `sessions`, `github`: Jardin's features that are on for it
/// now (`exa` also needs its key; `sessions` is pi's).
#[allow(clippy::too_many_arguments)]
pub fn declared(
    row: &SessionRow,
    cwd: &Path,
    nix_daemon: bool,
    local_ports: &[u16],
    drive_access: Option<&str>,
    links: &[Value],
    exa: bool,
    sessions: bool,
    github: bool,
) -> Value {
    let agy = row.agent == "agy";
    // Google access: access tokens from the server's token socket, never a sign-in.
    let mut google = Vec::new();
    if row.drive {
        google.push(json!({"service": "drive", "access": drive_access}));
    }
    if row.colab {
        google.push(json!({"service": "colab"}));
    }
    let mut mcp: Vec<&str> = Vec::new();
    if row.colab {
        mcp.push("colab");
    }
    if agy && row.drive {
        mcp.push("drive");
    }
    if agy && sessions {
        mcp.push("sessions");
    }
    json!({
        "agent": row.agent,
        // agy always approves its own actions here (--dangerously-skip-permissions); pi doesn't
        // ask for permissions at all.
        "skip_permissions": true,
        "trusted_folder": if agy { Some(path_str(cwd)) } else { None },
        "own_sandbox_off": agy,
        "nix_daemon": nix_daemon,
        "network": if agy { "guard" } else { "internet" },
        "local_ports": if agy { Vec::new() } else { local_ports.to_vec() },
        "mcp": mcp,
        "google": google,
        // A socket to this server while it runs (messages, Google's tokens, GitHub).
        "socket": sessions || !google.is_empty() || github,
        "exa": exa,
        "sessions": sessions,
        "github": github,
        "skills": row.skills.iter().map(jardin_skills::brief).collect::<Vec<_>>(),
        "connected": links.iter().map(|l| json!({"id": l["id"], "title": l["title"]})).collect::<Vec<_>>(),
        "instructions_file": instructions_file(&row.agent),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_repository_without_a_slug_matches_its_project_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let clone = project.join("demo");
        std::fs::create_dir_all(&clone).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&clone)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        git(&["init", "-q"]);
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/demo.git",
        ]);
        let row = SessionRow::from_json(
            json!({
                "id": "s1234567",
                "project": "project",
                "agent": "pi",
                "repos": json!([{
                    "name": "demo", "base": "main", "base_sha": "abc",
                    "branch": "session/s1234567/work", "slug": ""
                }]).to_string(),
            })
            .as_object()
            .unwrap(),
        );
        let resolved = mounts(&row, &project, &tmp.path().join("workspace")).unwrap();
        assert!(resolved.iter().any(|(_, a, _)| a.ends_with("/demo")));
        let root = SafeDir::open(&project).unwrap();
        assert_eq!(
            clone_slug(&root.subdir("demo", false).unwrap(), &clone).as_deref(),
            Some("owner/demo")
        );
        let mut wrong: SessionRow = row.clone();
        wrong.repos[0].slug = "owner/other".into();
        assert!(mounts(&wrong, &project, &tmp.path().join("workspace")).is_err());
    }
}
