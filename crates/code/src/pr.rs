//! Pull requests from the sandbox (`pr open`, `pr merge`: sandbox/pr.sh).
//!
//! The agent drops a request as a JSON file in its `.pr/requests/` (and a git bundle in
//! `.pr/bundles/`); the server takes each one, does it, removes the request, and writes
//! `.pr/status.json` for `pr status`. The `.pr` folder is the agent's to write, so it is read
//! and written only through [`SafeDir`] (the old server followed a symlink there and could be
//! made to write files anywhere), and a bundle is copied to a private file before git sees it.
//!
//! `pr merge` doesn't merge: it records that the agent asks to (with the words it quotes from
//! you), and the pull request shows Merge and Decline until a person decides.

use std::sync::LazyLock;

use jardin_core::ApiError;
use regex::Regex;
use serde_json::{Value, json};

use crate::db::SessionRow;
use crate::fsx::SafeDir;
use crate::repos::Repos;

static BUNDLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]+-[A-Za-z0-9._-]+\.bundle$").unwrap());
const REQUEST_CAP: u64 = 1 << 20;
const BUNDLE_CAP: u64 = 2 << 30;

/// What one request came to: a pull request (opened, updated, or asked to be merged) to tell
/// the UI about, or why it was refused.
pub enum Outcome {
    Pr(Value),
    Refused { repo: String, error: String },
}

/// Takes every request waiting in the session's `.pr`. `private` is a folder of the server's own
/// for the bundles' copies.
pub fn take(
    row: &SessionRow,
    pr: &SafeDir,
    private: &std::path::Path,
    git: &dyn Repos,
) -> Vec<Outcome> {
    let Ok(Some(rustix::fs::FileType::Directory)) = pr.kind("requests") else {
        return Vec::new();
    };
    let Ok(requests) = pr.subdir("requests", false) else {
        return Vec::new();
    };
    let mut names: Vec<String> = requests
        .list()
        .unwrap_or_default()
        .into_iter()
        .filter(|(n, k)| n.ends_with(".json") && *k == rustix::fs::FileType::RegularFile)
        .map(|(n, _)| n)
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let req = requests
            .read(&name, REQUEST_CAP)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let repo = req
            .as_ref()
            .and_then(|r| r.get("repo"))
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        let r = match &req {
            Some(r) if r.get("action").and_then(Value::as_str) == Some("merge") => {
                merge_request(row, r, git)
            }
            Some(r) => hand_back(row, r, pr, private, git),
            None => Err(ApiError::bad_request("the request isn't JSON")),
        };
        match r {
            Ok(v) => out.push(Outcome::Pr(v)),
            Err(e) => {
                tracing::warn!(session = %row.id, request = %name, error = %e.detail, "pr request refused");
                out.push(Outcome::Refused {
                    repo,
                    error: e.detail,
                });
            }
        }
        let _ = requests.remove_file(&name);
    }
    out
}

fn hand_back(
    row: &SessionRow,
    req: &Value,
    pr: &SafeDir,
    private: &std::path::Path,
    git: &dyn Repos,
) -> Result<Value, ApiError> {
    let name = req.get("repo").and_then(Value::as_str).unwrap_or("");
    let repo = row.repos.iter().find(|r| r.name == name).ok_or_else(|| {
        ApiError::bad_request(format!("{name} isn't one of this session's repositories"))
    })?;
    let bundle = req.get("bundle").and_then(Value::as_str).unwrap_or("");
    if !BUNDLE.is_match(bundle) {
        return Err(ApiError::bad_request("bad bundle name"));
    }
    std::fs::create_dir_all(private)?;
    let copy = private.join(format!("{}-{}", jardin_core::ids::token_hex(6), bundle));
    let bundles = pr
        .subdir("bundles", false)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    bundles
        .copy_out(bundle, &copy, BUNDLE_CAP)
        .map_err(|e| ApiError::bad_request(format!("the bundle: {e}")))?;
    let branch = req.get("branch").and_then(Value::as_str).unwrap_or("");
    let r = git.import_session_branch(name, &copy, branch, &row.id);
    let _ = std::fs::remove_file(&copy);
    r?;
    let into = req
        .get("into")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&repo.base);
    let title = req.get("title").and_then(Value::as_str).unwrap_or("");
    let body: String = req
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(20000)
        .collect();
    let v = git.open_pr(name, branch, into, title, &body, &row.id)?;
    let _ = bundles.remove_file(bundle);
    Ok(v)
}

/// `pr merge` from the sandbox: one of this session's own open pull requests. It has to quote
/// what you asked (`asked`); a person then merges it, or declines.
fn merge_request(row: &SessionRow, req: &Value, git: &dyn Repos) -> Result<Value, ApiError> {
    let name = req.get("repo").and_then(Value::as_str).unwrap_or("");
    let number = req
        .get("number")
        .and_then(|n| {
            n.as_i64()
                .or_else(|| n.as_str().and_then(|s| s.parse().ok()))
        })
        .ok_or_else(|| ApiError::bad_request("pr merge needs the pull request's number"))?;
    let asked: String = req
        .get("asked")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect();
    if asked.is_empty() {
        return Err(ApiError::bad_request(
            "pr merge needs --asked: what the user said when asking for the merge",
        ));
    }
    let pr = git
        .prs()?
        .into_iter()
        .find(|p| p["repo"] == name && p["number"].as_i64() == Some(number))
        .filter(|p| p["session"].as_str() == Some(row.id.as_str()))
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "#{number} in {name} isn't one of this session's pull requests"
            ))
        })?;
    let id = pr["id"]
        .as_i64()
        .ok_or_else(|| ApiError::internal("a pull request without an id"))?;
    let v = git.request_merge(id, &format!("session {}", row.id), &asked)?;
    tracing::info!(session = %row.id, number, repo = name, asked = %asked, "the agent asks to merge a pull request");
    Ok(v)
}

/// `.pr/status.json`: the session's pull requests, and the last refusal until the next request.
pub fn write_status(row: &SessionRow, pr: &SafeDir, git: &dyn Repos, error: Option<(&str, &str)>) {
    let mut rows: Vec<Value> = git
        .prs()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p["session"].as_str() == Some(row.id.as_str()))
        .map(|p| {
            let state = if p["state"] == "open" && !p["merge_request"].is_null() { json!("merge asked") } else { p["state"].clone() };
            json!({"repo": p["repo"], "number": p["number"], "title": p["title"], "state": state, "source": p["source"], "target": p["target"]})
        })
        .collect();
    if let Some((repo, e)) = error {
        rows.push(json!({"repo": repo, "number": 0, "title": "(not handed back)", "state": "error", "source": "", "target": "", "error": e}));
    }
    let text = serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".into());
    if let Err(e) = pr.write_atomic("status.json", text.as_bytes()) {
        tracing::warn!(session = %row.id, error = %e, "couldn't write pr status");
    }
}

/// `.pr/repos.json`: each repository's base commit and branch, for `pr open`.
pub fn write_repos(row: &SessionRow, pr: &SafeDir) -> Result<(), ApiError> {
    let m: serde_json::Map<String, Value> = row
        .repos
        .iter()
        .map(|r| (r.name.clone(), json!({"base": r.base_sha, "into": r.base})))
        .collect();
    pr.write_atomic("repos.json", Value::Object(m).to_string().as_bytes())
        .map_err(|e| ApiError::internal(e.to_string()))
}
