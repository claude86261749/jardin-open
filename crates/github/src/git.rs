//! Plain git, as the server runs it for GitHub repositories: no system or global configuration,
//! no hooks, no prompts, and the connected account's token only in the environment (never in an
//! argument, so it never shows up in a process list).
//!
//! Repositories are ordinary clones whose `origin` is a GitHub URL (`https://github.com/...`).
//! A project folder keeps them; a session gets a clone of each, with `origin` set to the same
//! URL and a branch of its own (`session/<id>/...`). The sandbox pushes with the credential
//! helper it asks the session's socket for; the server itself only fetches and clones.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use base64::Engine;
use jardin_core::{ApiError, ApiResult};
use serde_json::{Value, json};

fn git_cmd() -> Command {
    let mut c = Command::new("git");
    c.args(["-c", "credential.helper=", "-c", "core.hooksPath=/dev/null"]);
    c.env("GIT_CONFIG_NOSYSTEM", "1");
    c.env("GIT_CONFIG_GLOBAL", "/dev/null");
    c.env("GIT_TERMINAL_PROMPT", "0");
    c.env("LC_ALL", "C");
    c
}

/// Adds the account's token for github.com's HTTPS as an extra header, in the environment.
fn with_token(cmd: &mut Command, token: &str) {
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
    cmd.env("GIT_CONFIG_COUNT", "1");
    cmd.env(
        "GIT_CONFIG_KEY_0",
        "http.https://github.com/.extraheader",
    );
    cmd.env("GIT_CONFIG_VALUE_0", format!("Authorization: basic {basic}"));
}

fn run(mut cmd: Command, what: &str) -> ApiResult<String> {
    let out = cmd
        .output()
        .map_err(|e| ApiError::bad_request(format!("Couldn't run git ({what}): {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        if err.contains("could not read Username")
            || err.contains("Authentication failed")
            || err.contains("terminal prompts disabled")
        {
            return Err(ApiError::unauthorized(format!(
                "GitHub wouldn't authenticate git {what}: the connected account may not have access to the repository, or its sign-in expired. Reconnect GitHub in Settings › Code › GitHub"
            )));
        }
        return Err(ApiError::bad_request(format!(
            "git {what} failed: {}",
            if err.is_empty() { "no message" } else { err }
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn opt(cmd: Command, what: &str) -> Option<String> {
    run(cmd, what).ok().filter(|s| !s.is_empty())
}

/// The folder's `origin` URL, if it is a git clone with one.
pub fn origin_url(dir: &Path) -> Option<String> {
    let mut c = git_cmd();
    c.arg("-C").arg(dir).args(["config", "--get", "remote.origin.url"]);
    opt(c, "origin")
}

/// The branch a repository folder has checked out, if any.
pub fn current_branch(dir: &Path) -> Option<String> {
    let mut c = git_cmd();
    c.arg("-C")
        .arg(dir)
        .args(["symbolic-ref", "--short", "HEAD"]);
    opt(c, "branch")
}

/// `owner/repo`, when `url` is a GitHub HTTPS or SSH URL (or already `owner/repo`).
pub fn parse_github(url: &str) -> Option<String> {
    let s = url.trim().trim_end_matches('/');
    let s = s.strip_suffix(".git").unwrap_or(s);
    let rest = if let Some(r) = s.strip_prefix("https://github.com/") {
        r
    } else if let Some(r) = s.strip_prefix("http://github.com/") {
        r
    } else if let Some(r) = s.strip_prefix("ssh://git@github.com/") {
        r
    } else if let Some(r) = s.strip_prefix("git@github.com:") {
        r
    } else if let Some(r) = s.strip_prefix("github.com/") {
        r
    } else if !s.starts_with('/') && !s.contains(':') && !s.contains("//") {
        s
    } else {
        return None;
    };
    let rest = rest.trim_matches('/');
    let (owner, repo) = rest.split_once('/')?;
    if !valid_part(owner) || !valid_part(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn valid_part(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !s.starts_with('.')
        && !s.ends_with('.')
}

/// The clone URL for a GitHub repository (no credentials in it).
pub fn github_url(slug: &str) -> String {
    format!("https://github.com/{slug}.git")
}

/// Fetches `origin` of a repository folder, with the token when it is on GitHub.
pub fn fetch_origin(dir: &Path, token: Option<&str>) -> ApiResult<()> {
    let mut c = git_cmd();
    c.arg("-C").arg(dir);
    let slug = origin_url(dir).as_deref().and_then(parse_github)
        .ok_or_else(|| ApiError::bad_request("Expected a GitHub origin"))?;
    if let Some(t) = token {
        with_token(&mut c, t);
    }
    c.args(["-c", "protocol.allow=never", "-c", "protocol.https.allow=always",
        "-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=30",
        "fetch", "-q", "--no-tags", "--no-recurse-submodules", "--prune",
        &github_url(&slug), "+refs/heads/*:refs/remotes/origin/*"]);
    run(c, "fetch").map(|_| ())
}

/// Clones a GitHub repository into `dest`, which must not exist yet. Its `origin` is the plain
/// GitHub URL (no token).
pub fn clone_from_github(slug: &str, dest: &Path, token: &str) -> ApiResult<()> {
    if dest.exists() {
        return Err(ApiError::bad_request(format!(
            "{} is already there",
            dest.display()
        )));
    }
    let url = github_url(slug);
    let mut c = git_cmd();
    with_token(&mut c, token);
    c.args(["clone", "-q", "--"]).arg(&url).arg(dest);
    let r = run(c, "clone");
    if r.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    r.map(|_| ())
}

/// A session's clone: `dest` on a new branch `branch` at `base`, cloned from `src` (the project's
/// clone) with `origin` set to `origin_url`. Returns the base commit.
pub fn clone_into(
    src: &Path,
    origin_url: &str,
    dest: &Path,
    base: &str,
    branch: &str,
    author_name: &str,
    author_email: &str,
) -> ApiResult<String> {
    if dest.exists() {
        return Err(ApiError::bad_request(format!(
            "{} is already there",
            dest.display()
        )));
    }
    // Fetch updates remote-tracking refs, not the project's checked-out branch.
    // Never reset that checkout. Local-only clones may not have tracking refs yet.
    let mut check = git_cmd();
    check.args(["check-ref-format", &format!("refs/heads/{base}")]);
    run(check, "validate the base branch")?;
    let resolve = |prefix: &str| {
        let mut c = git_cmd();
        c.arg("-C").arg(src).args(["rev-parse", "--verify", "--end-of-options",
            &format!("{prefix}/{base}^{{commit}}")]);
        opt(c, "resolve the base branch")
    };
    let sha = resolve("refs/remotes/origin").or_else(|| resolve("refs/heads"))
        .ok_or_else(|| ApiError::bad_request(format!("No base branch named {base} in the project clone")))?;

    let mut c = git_cmd();
    c.args(["clone", "-q", "--no-hardlinks", "--no-checkout", "--"])
        .arg(src)
        .arg(dest);
    run(c, "clone")?;

    let at = |args: &[&str]| -> ApiResult<String> {
        let mut c = git_cmd();
        c.arg("-C").arg(dest).args(args);
        run(c, args.first().copied().unwrap_or("git"))
    };
    if let Err(e) = at(&["remote", "set-url", "origin", origin_url]) {
        let _ = std::fs::remove_dir_all(dest);
        return Err(e);
    }
    // A local clone otherwise advertises the stale local branch as origin/<base>.
    if let Err(e) = at(&["update-ref", &format!("refs/remotes/origin/{base}"), &sha])
        .and_then(|_| at(&["checkout", "-q", "-b", branch, &sha, "--"]))
    {
        let _ = std::fs::remove_dir_all(dest);
        return Err(e);
    }
    at(&["config", "--end-of-options", "user.name", author_name])?;
    at(&["config", "--end-of-options", "user.email", author_email])?;
    Ok(sha)
}

/// Is this a repository folder the server can clone from: a directory with its own `.git` and a
/// GitHub `origin`.
pub fn repo_origin(dir: &Path) -> Option<String> {
    if dir.is_symlink() || !dir.is_dir() || dir.join(".git").is_symlink() || !dir.join(".git").is_dir() {
        return None;
    }
    let url = origin_url(dir)?;
    parse_github(&url)?;
    Some(url)
}

/// The repositories in a project folder: direct children that are git clones with a GitHub
/// origin, by name.
pub fn list_clones(project_dir: &Path) -> Vec<Value> {
    let Ok(rd) = std::fs::read_dir(project_dir) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let dir = e.path();
            let origin = repo_origin(&dir)?;
            let slug = parse_github(&origin)?;
            let default = current_branch(&dir).unwrap_or_else(|| "main".into());
            Some(json!({"name": name, "default": default, "origin": origin, "slug": slug}))
        })
        .collect();
    out.sort_by(|a, b| {
        let an = a["name"].as_str().unwrap_or("").to_lowercase();
        let bn = b["name"].as_str().unwrap_or("").to_lowercase();
        an.cmp(&bn)
    });
    out
}

/// A session branch: `session/<session>/<something>`, a name git accepts.
pub fn check_branch(branch: &str, session: &str) -> Result<(), String> {
    if session.is_empty() || session.contains(['/', '\0']) || session.starts_with('.') {
        return Err("Not a session id".into());
    }
    let prefix = format!("session/{session}/");
    if !branch.starts_with(&prefix) || branch.len() > 240 {
        return Err(format!("A session may only work on branches under {prefix}"));
    }
    if branch.contains("..")
        || branch.contains("@{")
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with(".lock")
        || !branch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
        || branch.split('/').any(|c| c.is_empty() || c.starts_with('.') || c.ends_with('.'))
    {
        return Err(format!("{branch} isn't a valid branch name"));
    }
    Ok(())
}

/// Git's arguments, as `OsStr`s, from strings: a small helper for callers.
#[allow(dead_code)]
pub(crate) fn args<S: AsRef<OsStr>>(a: &[S]) -> Vec<&OsStr> {
    a.iter().map(AsRef::as_ref).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_urls() {
        for (url, slug) in [
            ("https://github.com/owner/repo", "owner/repo"),
            ("https://github.com/owner/repo.git", "owner/repo"),
            ("http://github.com/owner/repo/", "owner/repo"),
            ("https://github.com/owner/repo.git/", "owner/repo"),
            ("git@github.com:owner/repo.git", "owner/repo"),
            ("ssh://git@github.com/owner/repo.git", "owner/repo"),
            ("owner/repo", "owner/repo"),
            ("my-org/my_repo.name", "my-org/my_repo.name"),
        ] {
            assert_eq!(parse_github(url).as_deref(), Some(slug), "{url}");
        }
        for bad in [
            "https://gitlab.com/owner/repo",
            "https://github.com/owner",
            "https://github.com/owner/repo/extra",
            "file:///tmp/repo",
            "/tmp/repo",
            "ext::sh -c evil",
            "",
        ] {
            assert_eq!(parse_github(bad), None, "{bad}");
        }
        assert_eq!(github_url("o/r"), "https://github.com/o/r.git");
    }

    fn sh(dir: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(["-c", "core.hooksPath=/dev/null", "-C"])
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    #[test]
    fn clones_and_lists_a_project_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let repo = project.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
        sh(&repo, &["add", "a.txt"]);
        sh(&repo, &["commit", "-q", "-m", "first"]);
        sh(
            &repo,
            &["remote", "add", "origin", "https://github.com/owner/repo.git"],
        );

        assert_eq!(
            repo_origin(&repo).as_deref(),
            Some("https://github.com/owner/repo.git")
        );
        let clones = list_clones(&project);
        assert_eq!(clones.len(), 1);
        assert_eq!(clones[0]["name"], "repo");
        assert_eq!(clones[0]["slug"], "owner/repo");
        assert_eq!(clones[0]["default"], "main");

        // Simulate a fetch after a merge: only origin/main moves, not local main.
        sh(&repo, &["checkout", "-qb", "upstream"]);
        std::fs::write(repo.join("a.txt"), "merged\n").unwrap();
        sh(&repo, &["commit", "-qam", "merge"]);
        sh(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        sh(&repo, &["checkout", "-q", "main"]);
        sh(&repo, &["branch", "-D", "upstream"]);
        let dest = tmp.path().join("session/repo");
        let sha = clone_into(
            &repo,
            "https://github.com/owner/repo.git",
            &dest,
            "main",
            "session/s1/work",
            "pi (session s1)",
            "pi-s1@local",
        )
        .unwrap();
        assert_eq!(sha.len(), 40);
        assert_eq!(current_branch(&dest).as_deref(), Some("session/s1/work"));
        assert_eq!(
            origin_url(&dest).as_deref(),
            Some("https://github.com/owner/repo.git")
        );
        assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "merged\n");
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "hello\n");
        sh(&dest, &["diff", "--exit-code", "origin/main", "HEAD"]);
        // A branch name that isn't the session's is refused by check_branch (the caller).
        assert!(check_branch("main", "s1").is_err());
    }

    #[test]
    fn session_branches() {
        let sid = "3cfe68e0";
        assert!(check_branch("session/3cfe68e0/work", sid).is_ok());
        assert!(check_branch("session/3cfe68e0/a/b-1.2_x", sid).is_ok());
        for bad in [
            "main",
            "session/other/work",
            "session/3cfe68e0/",
            "session/3cfe68e0/../x",
            "session/3cfe68e0/x y",
            "session/3cfe68e0/.hidden",
            "session/3cfe68e0/x.lock",
        ] {
            assert!(check_branch(bad, sid).is_err(), "{bad}");
        }
    }
}
