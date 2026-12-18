//! The chat tables and their migrations.
//!
//! Step 1 is the schema the Python server ended with, written so that it also accepts a database
//! that server made at any version: tables are created only when missing, and its later column
//! additions are made only when missing, as it made them (a batch's own `settings`; a file's
//! `origin`, `used` and `forgotten`, marking the files of batch chats as batch files once).
//! New changes go in new steps, after it.

use anyhow::Result;
use jardin_store::rusqlite::{self, Connection, Transaction};
use jardin_store::{Db, Step, ensure_column};

const SCHEMA: &str = "
create table if not exists chats(
  id text primary key, title text not null, created real, updated real,
  settings text not null default '{}', batch_id text, batch_conv text,
  priority integer not null default 0);
create table if not exists messages(
  id text primary key, chat_id text not null, seq integer not null,
  role text not null, text text not null default '', attachments text not null default '[]',
  status text not null, error text, error_kind text, tries integer not null default 0,
  next_try_at real, meta text not null default '{}', created real, updated real);
create index if not exists messages_chat on messages(chat_id, seq);
create index if not exists messages_status on messages(status);
create table if not exists files(
  id text primary key, name text, type text, size integer, created real);
create table if not exists batches(
  id text primary key, name text, title text, created real,
  manifest text, warnings text not null default '[]');
";

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("pragma table_info({table})"))?;
    let names = stmt.query_map([], |r| r.get::<_, String>(1))?;
    for n in names {
        if n? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn step1(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(SCHEMA)?;
    ensure_column(tx, "batches", "settings", "text not null default '{}'")?;
    if !has_column(tx, "files", "origin")? {
        tx.execute_batch(
            "alter table files add column origin text not null default 'upload';
             alter table files add column used real;
             alter table files add column forgotten real;",
        )?;
        // Files of batch chats were never the user's own uploads.
        let lists: Vec<String> = {
            let mut stmt = tx.prepare(
                "select attachments from messages m join chats c on c.id=m.chat_id where c.batch_id is not null",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, Option<String>>(0))?;
            rows.filter_map(|r| r.transpose())
                .collect::<rusqlite::Result<_>>()?
        };
        for list in lists {
            let ids: Vec<String> = serde_json::from_str(&list).unwrap_or_default();
            for id in ids {
                tx.execute("update files set origin='batch' where id=?", [id])?;
            }
        }
    }
    // A database made before `used` and `forgotten` came, but after `origin` (never released
    // that way, but cheap to accept).
    ensure_column(tx, "files", "used", "real")?;
    ensure_column(tx, "files", "forgotten", "real")?;
    Ok(())
}

pub(super) fn migrate(db: &Db) -> Result<()> {
    db.migrate("chat", &[Step::Code(step1)])
}
