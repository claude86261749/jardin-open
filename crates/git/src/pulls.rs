//! Pull requests: rows of `pull_requests`, between two branches of one repository.
//!
//! A merge is computed without a working copy (`git merge-tree --write-tree`), so it never
//! touches a checkout, and the target moves only if it hasn't moved meanwhile (`update-ref`
//! with the old value).
//!
//! **Only a person merges.** An agent that wants a merge asks for it ([`GitStore::request_merge`]):
//! that is kept on the pull request, with what the person said when asking the agent, and waits
//! for the person's click on Merge (or Decline). The merge then says it was asked for.

use std::path::Path;

use jardin_store::{params, rusqlite};
use serde_json::{Value, json};

use crate::error::{GitError, Result, refuse};
use crate::model::{MergeRequest, Mergeable, PrState, PullRequest};
use crate::names::check_branch;
use crate::store::GitStore;

/// Bytes of patch shown for a pull request.
const DIFF_LIMIT: usize = 600_000;
/// What an agent quotes of your words, at most (characters).
const ASKED_LIMIT: usize = 500;

const COLUMNS: &str = "id, repo, number, title, body, source, target, state, session, created, updated, \
                       merged_at, merge_commit, head, merged_by, merge_request";

fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PullRequest> {
    let state: String = r.get("state")?;
    let state = PrState::parse(&state).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            7,
            rusqlite::types::Type::Text,
            format!("unknown state {state:?}").into(),
        )
    })?;
    let merge_request: Option<String> = r.get("merge_request")?;
    Ok(PullRequest {
        id: r.get("id")?,
        repo: r.get("repo")?,
        number: r.get("number")?,
        title: r.get("title")?,
        body: r.get("body")?,
        source: r.get("source")?,
        target: r.get("target")?,
        state,
        session: r.get("session")?,
        created: r.get("created")?,
        updated: r.get("updated")?,
        merged_at: r.get("merged_at")?,
        merge_commit: r.get("merge_commit")?,
        head: r.get("head")?,
        merged_by: r.get("merged_by")?,
        // Unreadable (it never should be): as if none was asked, so nothing merges on its account.
        merge_request: merge_request.and_then(|t| serde_json::from_str(&t).ok()),
    })
}

impl GitStore {
    // ------------------------------------------------------------ reading

    /// Pull requests, the most recently changed first; of one repository, in one state, if given.
    pub fn pull_requests(
        &self,
        repo: Option<&str>,
        state: Option<&str>,
    ) -> Result<Vec<PullRequest>> {
        let sql = format!(
            "select {COLUMNS} from pull_requests where (?1 is null or repo=?1) and (?2 is null or state=?2) order by updated desc"
        );
        Ok(self.db.with(|c| {
            c.prepare(&sql)?
                .query_map(params![repo, state], from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()
        })?)
    }

    /// Every pull request, as the API sends them.
    pub fn prs(&self) -> Result<Vec<Value>> {
        Ok(self
            .pull_requests(None, None)?
            .iter()
            .map(PullRequest::to_json)
            .collect())
    }

    pub fn pull_request(&self, id: i64) -> Result<PullRequest> {
        let sql = format!("select {COLUMNS} from pull_requests where id=?");
        let found = self.db.with(|c| match c.query_row(&sql, [id], from_row) {
            Ok(pr) => Ok(Some(pr)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        })?;
        found.ok_or_else(|| GitError::Refused(format!("No pull request {id}")))
    }

    /// One pull request, as the API sends it.
    pub fn pr(&self, id: i64) -> Result<Value> {
        Ok(self.pull_request(id)?.to_json())
    }

    // ------------------------------------------------------------ opening

    /// Opens a pull request from `source` into `target` (the default branch when ""), or updates
    /// the open one between the same branches. An update that brings new commits drops a merge
    /// request the agent made for the old ones: what was asked for isn't what is there now.
    pub fn open_pr(
        &self,
        repo: &str,
        source: &str,
        target: &str,
        title: &str,
        body: &str,
        session: Option<&str>,
    ) -> Result<Value> {
        let p = self.path(repo)?;
        let target = if target.is_empty() {
            self.default_branch(&p)?
        } else {
            target.to_string()
        };
        for b in [source, target.as_str()] {
            if !self.has_branch_at(&p, b)? {
                refuse!("No branch {b} in {repo}");
            }
        }
        if source == target {
            refuse!("A pull request needs two different branches");
        }
        let title: String = title.trim().chars().take(200).collect();
        let title = if title.is_empty() {
            source.to_string()
        } else {
            title
        };
        let head = self.branch_tip(&p, repo, source)?;
        let now = jardin_core::time::now();
        let id = self.db.tx(|tx| {
            let existing: Option<(i64, Option<String>)> = match tx.query_row(
                "select id, head from pull_requests where repo=? and source=? and target=? and state='open'",
                params![repo, source, target],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ) {
                Ok(row) => Some(row),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(e.into()),
            };
            if let Some((id, old_head)) = existing {
                let same_commits = old_head.as_deref() == Some(head.as_str());
                tx.execute(
                    "update pull_requests set title=?, body=?, head=?, updated=?,
                       merge_request = case when ? then merge_request else null end
                     where id=?",
                    params![title, body, head, now, same_commits, id],
                )?;
                return Ok(id);
            }
            let number: i64 =
                tx.query_row("select coalesce(max(number), 0) + 1 from pull_requests where repo=?", [repo], |r| r.get(0))?;
            tx.execute(
                "insert into pull_requests(repo, number, title, body, source, target, state, session, created, updated, head)
                 values(?,?,?,?,?,?, 'open', ?,?,?,?)",
                params![repo, number, title, body, source, target, session, now, now, head],
            )?;
            Ok(tx.last_insert_rowid())
        })?;
        self.pr(id)
    }

    /// The commit at the tip of branch `b`.
    fn branch_tip(&self, p: &Path, repo: &str, b: &str) -> Result<String> {
        self.resolve_at(p, repo, &format!("refs/heads/{}", check_branch(b)?))
    }

    // ------------------------------------------------------------ the detail page

    /// A pull request with its commits, diff, and whether it can be merged.
    pub fn pr_detail(&self, id: i64) -> Result<Value> {
        let pr = self.pull_request(id)?;
        let p = self.path(&pr.repo)?;
        let src_ok = self.has_branch_at(&p, &pr.source).unwrap_or(false);
        let tgt_ok = self.has_branch_at(&p, &pr.target).unwrap_or(false);
        // Merged: what the merge brought (from the target before it to the head merged).
        let (base, head) = match (&pr.state, &pr.merge_commit) {
            (PrState::Merged, Some(mc)) => (
                format!("{mc}^1"),
                pr.head.clone().unwrap_or_else(|| mc.clone()),
            ),
            _ => (
                format!("refs/heads/{}", pr.target),
                if src_ok {
                    format!("refs/heads/{}", pr.source)
                } else {
                    pr.head.clone().unwrap_or_default()
                },
            ),
        };
        let mut d = pr.to_json();
        let obj = d.as_object_mut().expect("a pull request is an object");
        obj.insert("source_exists".into(), json!(src_ok));
        obj.insert("target_exists".into(), json!(tgt_ok));
        match self.changes(&p, &pr.repo, &base, &head) {
            Ok((commits, stat, patch, truncated)) => {
                obj.insert("commits".into(), commits);
                obj.insert("stat".into(), json!(stat));
                obj.insert("truncated".into(), json!(truncated));
                obj.insert("patch".into(), json!(patch));
            }
            Err(GitError::Refused(e)) => {
                obj.insert("commits".into(), json!([]));
                obj.insert("stat".into(), json!(""));
                obj.insert("patch".into(), json!(""));
                obj.insert("truncated".into(), json!(false));
                obj.insert("error".into(), json!(e));
            }
            Err(e) => return Err(e),
        }
        if pr.state == PrState::Open && src_ok && tgt_ok {
            obj.insert(
                "mergeable".into(),
                self.mergeable(&pr.repo, &pr.target, &pr.source)?.to_json(),
            );
        }
        Ok(d)
    }

    /// The commits, `--numstat` and patch from where `head` left `base` to `head`.
    fn changes(
        &self,
        p: &Path,
        repo: &str,
        base: &str,
        head: &str,
    ) -> Result<(Value, String, String, bool)> {
        let mb = self
            .git
            .at(p)
            .args(["merge-base", "--end-of-options", base, head])
            .text()?;
        let commits = serde_json::to_value(self.log(repo, head, 200, Some(&mb))?)
            .map_err(anyhow::Error::from)?;
        let stat = self
            .git
            .at(p)
            .args(["diff", "--numstat", "--end-of-options", &mb, head])
            .text()?;
        let patch = self
            .git
            .at(p)
            .args([
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--end-of-options",
                &mb,
                head,
            ])
            .ok()?
            .stdout;
        let truncated = patch.len() > DIFF_LIMIT;
        let shown = String::from_utf8_lossy(&patch[..patch.len().min(DIFF_LIMIT)]).into_owned();
        Ok((commits, stat, shown, truncated))
    }

    /// Whether `source` can be merged into `target` now, and how.
    pub fn mergeable(&self, repo: &str, target: &str, source: &str) -> Result<Mergeable> {
        let p = self.path(repo)?;
        let (t, s) = (
            self.branch_tip(&p, repo, target)?,
            self.branch_tip(&p, repo, source)?,
        );
        self.mergeable_at(&p, &t, &s, target, source)
    }

    /// [`GitStore::mergeable`] for these two commits (so what is merged is what was checked).
    fn mergeable_at(
        &self,
        p: &Path,
        t: &str,
        s: &str,
        target: &str,
        source: &str,
    ) -> Result<Mergeable> {
        let ancestor = |a: &str, b: &str| -> Result<bool> {
            Ok(self
                .git
                .at(p)
                .args(["merge-base", "--is-ancestor", "--end-of-options", a, b])
                .run()?
                .success())
        };
        if ancestor(s, t)? {
            return Ok(Mergeable::Nothing {
                detail: format!("{target} already has every commit of {source}"),
            });
        }
        if ancestor(t, s)? {
            return Ok(Mergeable::FastForward);
        }
        let out = self
            .git
            .at(p)
            .args([
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "--end-of-options",
                t,
                s,
            ])
            .run()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut lines = text.trim().split('\n');
        match out.code() {
            Some(0) => Ok(Mergeable::Merge {
                tree: lines.next().unwrap_or("").to_string(),
            }),
            Some(1) => Ok(Mergeable::Conflict {
                files: lines
                    .skip(1)
                    .filter(|l| !l.is_empty())
                    .take(100)
                    .map(str::to_string)
                    .collect(),
                detail: format!(
                    "The branches change the same lines; the session's branch needs a rebase on {target}"
                ),
            }),
            _ => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                Err(GitError::Refused(if err.is_empty() {
                    "git merge-tree failed".into()
                } else {
                    err
                }))
            }
        }
    }

    // ------------------------------------------------------------ merging

    /// Merges an open pull request into its target.
    ///
    /// `by`: who merged it, when it isn't the person at the UI. With `None` (the person's
    /// click), a merge the agent asked for is credited as asked: `merged_by` says
    /// `"you, as asked by the agent in <by>: <asked>"`.
    pub fn merge(&self, id: i64, by: Option<&str>) -> Result<Value> {
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let pr = self.pull_request(id)?;
        if pr.state != PrState::Open {
            refuse!("Only an open pull request can be merged");
        }
        let p = self.path(&pr.repo)?;
        let old = self.branch_tip(&p, &pr.repo, &pr.target)?;
        let head = self.branch_tip(&p, &pr.repo, &pr.source)?;
        let new = match self.mergeable_at(&p, &old, &head, &pr.target, &pr.source)? {
            Mergeable::FastForward => head.clone(),
            Mergeable::Merge { tree } => {
                let msg = format!(
                    "Merge pull request #{}: {}\n\n{}",
                    pr.number, pr.title, pr.body
                )
                .trim()
                .to_string()
                    + "\n";
                self.git
                    .at(&p)
                    .args(["commit-tree", &tree, "-p", &old, "-p", &head, "-F", "-"])
                    .input(msg)
                    .text()?
            }
            Mergeable::Nothing { detail } | Mergeable::Conflict { detail, .. } => {
                refuse!("{detail}")
            }
        };
        let target = format!("refs/heads/{}", pr.target);
        let reason = format!("merge pull request #{}", pr.number);
        // With the old value: only if the target hasn't moved since it was checked.
        self.git
            .at(&p)
            .args([
                "update-ref",
                "-m",
                &reason,
                "--end-of-options",
                &target,
                &new,
                &old,
            ])
            .ok()?;
        let merged_by = match (by, &pr.merge_request) {
            (Some(by), _) => Some(by.to_string()),
            (None, Some(asked)) => Some(format!(
                "you, as asked by the agent in {}: {}",
                asked.by, asked.asked
            )),
            (None, None) => None,
        };
        let now = jardin_core::time::now();
        self.db.exec(
            "update pull_requests set state='merged', merged_at=?, merge_commit=?, head=?, updated=?, merged_by=?,
               merge_request=null where id=?",
            params![now, new, head, now, merged_by, id],
        )?;
        self.pr(id)
    }

    /// An agent asks for the merge of an open pull request: kept on it, nothing merged. A person
    /// merges it (or declines) in the UI. `by` names who asks as the UI shows it
    /// (`session <id>`); `asked` is what the person said when asking the agent for the merge.
    ///
    /// Refused at once when it couldn't be merged now (a conflict, nothing to merge), so the
    /// agent learns it while it can still do something about it.
    pub fn request_merge(&self, id: i64, by: &str, asked: &str) -> Result<Value> {
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let pr = self.pull_request(id)?;
        if pr.state != PrState::Open {
            refuse!("Only an open pull request can be merged");
        }
        let asked: String = asked
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(ASKED_LIMIT)
            .collect();
        if asked.is_empty() {
            refuse!("A merge request needs what the user said when asking for the merge");
        }
        let m = self.mergeable(&pr.repo, &pr.target, &pr.source)?;
        if !m.ok() {
            let detail = match m {
                Mergeable::Nothing { detail } | Mergeable::Conflict { detail, .. } => detail,
                _ => "Can't be merged".into(),
            };
            refuse!("{detail}");
        }
        let now = jardin_core::time::now();
        let request = MergeRequest {
            by: by.to_string(),
            asked,
            at: now,
        };
        let text = serde_json::to_string(&request).map_err(anyhow::Error::from)?;
        self.db.exec(
            "update pull_requests set merge_request=?, updated=? where id=?",
            params![text, now, id],
        )?;
        self.pr(id)
    }

    /// The person doesn't want the merge the agent asked for.
    pub fn decline_merge_request(&self, id: i64) -> Result<Value> {
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let pr = self.pull_request(id)?;
        if pr.merge_request.is_none() {
            refuse!("No merge was asked for #{} of {}", pr.number, pr.repo);
        }
        let now = jardin_core::time::now();
        self.db.exec(
            "update pull_requests set merge_request=null, updated=? where id=?",
            params![now, id],
        )?;
        self.pr(id)
    }

    /// Closes (`Closed`) or reopens (`Open`) a pull request. Closing drops a merge request.
    pub fn set_state(&self, id: i64, state: PrState) -> Result<Value> {
        let _one = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let pr = self.pull_request(id)?;
        match state {
            PrState::Closed if pr.state != PrState::Open => {
                refuse!("Only an open pull request can be closed")
            }
            PrState::Open if pr.state != PrState::Closed => {
                refuse!("Only a closed pull request can be reopened")
            }
            PrState::Open if !self.has_branch(&pr.repo, &pr.source)? => {
                refuse!("The branch {} is gone", pr.source)
            }
            PrState::Merged => refuse!("A pull request is merged by merging it"),
            _ => {}
        }
        self.db.exec(
            "update pull_requests set state=?, updated=?, merge_request=null where id=?",
            params![state.as_str(), jardin_core::time::now(), id],
        )?;
        self.pr(id)
    }
}
