//! What the store answers, as the API sends it. Field names and shapes are the Python server's,
//! which the UI reads.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A repository, as listed (`branch_count`) or read on its own (`branches`, `git`).
#[derive(Debug, Clone, Serialize)]
pub struct Repo {
    pub name: String,
    pub description: String,
    pub created: Option<f64>,
    /// The default branch (HEAD).
    pub default: String,
    pub open_prs: i64,
    /// Your remote's URL, or "".
    pub origin: String,
    #[serde(flatten)]
    pub detail: RepoDetail,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum RepoDetail {
    Full {
        branches: Vec<Branch>,
        /// The git that pushes and pulls (yours).
        git: String,
    },
    Light {
        branch_count: usize,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Branch {
    pub name: String,
    pub sha: String,
    /// When its last commit was made (seconds).
    pub when: i64,
    pub subject: String,
    pub default: bool,
    /// Commits it has that the default branch hasn't, and the other way round.
    pub ahead: i64,
    pub behind: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Commit {
    pub sha: String,
    pub author: String,
    pub when: i64,
    pub subject: String,
}

/// What a push or a pull did.
#[derive(Debug, Clone, Serialize)]
pub struct RemoteResult {
    pub ok: bool,
    pub branches: Vec<String>,
    /// What git said.
    pub output: String,
    /// The git that ran (yours).
    pub git: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

impl PrState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(Self::Open),
            "merged" => Some(Self::Merged),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }
}

/// An agent's request to merge, waiting for a person to merge it (or decline).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeRequest {
    /// Who asked, as the UI names it: `session <id>`.
    pub by: String,
    /// What the person said when asking the agent for the merge, as the agent quoted it.
    pub asked: String,
    pub at: f64,
}

/// A pull request: one row of `pull_requests`.
#[derive(Debug, Clone, Serialize)]
pub struct PullRequest {
    pub id: i64,
    pub repo: String,
    /// Its number within the repository (#1, #2, ...).
    pub number: i64,
    pub title: String,
    pub body: String,
    pub source: String,
    pub target: String,
    pub state: PrState,
    /// The code session that opened it, if one did.
    pub session: Option<String>,
    pub created: Option<f64>,
    pub updated: Option<f64>,
    pub merged_at: Option<f64>,
    pub merge_commit: Option<String>,
    /// The source's commit when it was opened, updated or merged.
    pub head: Option<String>,
    /// Who merged it, when that needs saying (an agent's request was merged).
    pub merged_by: Option<String>,
    pub merge_request: Option<MergeRequest>,
}

impl PullRequest {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Whether the source can be merged into the target, and how.
#[derive(Debug, Clone, PartialEq)]
pub enum Mergeable {
    /// The target has every commit already.
    Nothing {
        detail: String,
    },
    FastForward,
    /// A merge commit, with this tree.
    Merge {
        tree: String,
    },
    Conflict {
        files: Vec<String>,
        detail: String,
    },
}

impl Mergeable {
    pub fn ok(&self) -> bool {
        matches!(self, Self::FastForward | Self::Merge { .. })
    }

    /// As the UI reads it: `{"ok", "kind", ...}`.
    pub fn to_json(&self) -> Value {
        use serde_json::json;
        match self {
            Self::Nothing { detail } => json!({"ok": false, "kind": "nothing", "detail": detail}),
            Self::FastForward => json!({"ok": true, "kind": "fast-forward"}),
            Self::Merge { tree } => json!({"ok": true, "kind": "merge", "tree": tree}),
            Self::Conflict { files, detail } => {
                json!({"ok": false, "kind": "conflict", "files": files, "detail": detail})
            }
        }
    }
}
