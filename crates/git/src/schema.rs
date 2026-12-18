//! The store's tables: `repos` and `pull_requests`, as the Python server made them.

use jardin_store::{Db, Step, ensure_column};

const TABLES: &str = "
create table if not exists repos(
  name text primary key, description text not null default '', created real);
create table if not exists pull_requests(
  id integer primary key autoincrement, repo text not null, number integer not null,
  title text not null, body text not null default '', source text not null, target text not null,
  state text not null default 'open', session text, created real, updated real,
  merged_at real, merge_commit text, head text);
create unique index if not exists pr_number on pull_requests(repo, number);
";

/// 1. The tables as the Python server left them (it added `merged_by` to older databases).
/// 2. `merge_request`: an agent's request to merge, waiting for a person (JSON, or null).
const STEPS: &[Step] = &[
    Step::Code(|tx| {
        tx.execute_batch(TABLES)?;
        ensure_column(tx, "pull_requests", "merged_by", "text")
    }),
    Step::Code(|tx| ensure_column(tx, "pull_requests", "merge_request", "text")),
];

pub fn migrate(db: &Db) -> anyhow::Result<()> {
    db.migrate("git", STEPS)
}
