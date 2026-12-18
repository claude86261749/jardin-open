//! Chats, messages, files and batches, in the shared SQLite database.
//!
//! Everything the app knows lives here, so a server restart, a dropped extension or a reloaded
//! tab never loses a chat. The tables are the Python server's (`chats`, `messages`, `files`,
//! `batches`, `kv`); migration step 1 accepts a database it wrote, with its later column
//! additions. File bytes are in the data folder's `files/`, by content; batch archives in
//! `batches/`.
//!
//! What changed from the Python store:
//! - A message's `seq` is worked out in the same statement that inserts it, so two messages
//!   added at once can't get the same number.
//! - Changes of several rows (starting a batch, adding a file) are one transaction.
//! - File bytes are written to a temporary name and renamed, so a crash never leaves half a file
//!   under a file's id.
//! - The clock is injected ([`jardin_core::time::Clock`]), so tests control `created`/`updated`.

mod schema;
pub mod types;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use jardin_core::time::Clock;
use jardin_store::Db;
use jardin_store::rusqlite::{self, OptionalExtension, Row, params};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub use types::*;

/// The chat crate's tables.
#[derive(Clone)]
pub struct ChatStore {
    db: Db,
    root: PathBuf,
    clock: Arc<dyn Clock>,
}

/// File origins that make up the recent-files list you attach from again.
const SHARED: [&str; 2] = ["upload", "output"];

fn obj(text: Option<String>) -> Map<String, Value> {
    text.and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn json_of(text: Option<String>, default: Value) -> Value {
    jardin_core::json::parse_or(text.as_deref(), default)
}

fn bad_value(what: &str, got: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        format!("unknown {what} {got:?}").into(),
    )
}

fn chat_of(r: &Row) -> rusqlite::Result<Chat> {
    Ok(Chat {
        id: r.get("id")?,
        title: r.get::<_, Option<String>>("title")?.unwrap_or_default(),
        created: r.get::<_, Option<f64>>("created")?.unwrap_or(0.0),
        updated: r.get::<_, Option<f64>>("updated")?.unwrap_or(0.0),
        settings: obj(r.get("settings")?),
        batch_id: r.get("batch_id")?,
        batch_conv: r.get("batch_conv")?,
        priority: r.get::<_, Option<i64>>("priority")?.unwrap_or(0),
    })
}

fn message_of(r: &Row) -> rusqlite::Result<Message> {
    let role: String = r.get("role")?;
    let status: String = r.get("status")?;
    Ok(Message {
        id: r.get("id")?,
        chat_id: r.get("chat_id")?,
        seq: r.get("seq")?,
        role: Role::parse(&role).ok_or_else(|| bad_value("role", role.clone()))?,
        text: r.get::<_, Option<String>>("text")?.unwrap_or_default(),
        attachments: ids(Some(&json_of(r.get("attachments")?, Value::Array(vec![])))),
        status: Status::parse(&status).ok_or_else(|| bad_value("status", status.clone()))?,
        error: r.get("error")?,
        error_kind: r.get("error_kind")?,
        tries: r.get::<_, Option<i64>>("tries")?.unwrap_or(0),
        next_try_at: r.get("next_try_at")?,
        meta: obj(r.get("meta")?),
        created: r.get::<_, Option<f64>>("created")?.unwrap_or(0.0),
        updated: r.get::<_, Option<f64>>("updated")?.unwrap_or(0.0),
    })
}

fn file_of(r: &Row) -> rusqlite::Result<FileRec> {
    Ok(FileRec {
        id: r.get("id")?,
        name: r.get::<_, Option<String>>("name")?.unwrap_or_default(),
        mime: r.get::<_, Option<String>>("type")?.unwrap_or_default(),
        size: r.get::<_, Option<i64>>("size")?.unwrap_or(0),
        created: r.get::<_, Option<f64>>("created")?.unwrap_or(0.0),
        origin: r
            .get::<_, Option<String>>("origin")?
            .unwrap_or_else(|| "upload".into()),
        used: r.get("used")?,
        forgotten: r.get("forgotten")?,
    })
}

fn batch_of(r: &Row) -> rusqlite::Result<Batch> {
    let warnings = json_of(r.get("warnings")?, Value::Array(vec![]));
    Ok(Batch {
        id: r.get("id")?,
        name: r.get::<_, Option<String>>("name")?.unwrap_or_default(),
        title: r.get::<_, Option<String>>("title")?.unwrap_or_default(),
        created: r.get::<_, Option<f64>>("created")?.unwrap_or(0.0),
        manifest: json_of(r.get("manifest")?, Value::Object(Map::new())),
        warnings: ids(Some(&warnings)),
        settings: obj(r.get("settings")?),
    })
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// Writes `data` to `path` through a temporary file in the same folder.
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", jardin_core::ids::token_hex(4)));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

impl ChatStore {
    /// Opens the chat tables in `db` (migrating them) with the data folder `root`.
    pub fn new(db: Db, root: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Result<Self> {
        let root = root.into();
        for d in ["files", "batches"] {
            std::fs::create_dir_all(root.join(d))
                .with_context(|| format!("making {}", root.join(d).display()))?;
        }
        schema::migrate(&db)?;
        Ok(Self { db, root, clock })
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn now(&self) -> f64 {
        self.clock.now()
    }

    // ------------------------------------------------------------ kv

    pub fn kv(&self, key: &str) -> Option<Value> {
        self.db.kv_json(key).ok().flatten().filter(|v| !v.is_null())
    }

    pub fn kv_set(&self, key: &str, value: &impl serde::Serialize) -> Result<()> {
        self.db.kv_set(key, value)
    }

    // ------------------------------------------------------------ chats

    pub fn chat(&self, id: &str) -> Result<Option<Chat>> {
        self.db.with(|c| {
            c.query_row("select * from chats where id=?", [id], chat_of)
                .optional()
        })
    }

    /// Chats for the sidebar, newest first (all of them, or those named).
    pub fn chat_summaries(&self, ids: Option<&[String]>) -> Result<Vec<ChatSummary>> {
        let (filter, args): (String, Vec<String>) = match ids {
            Some([]) => return Ok(vec![]),
            Some(ids) => (
                format!("where c.id in ({})", placeholders(ids.len())),
                ids.to_vec(),
            ),
            None => (String::new(), vec![]),
        };
        let sql = format!(
            "select c.id, c.title, c.created, c.updated, c.batch_id, c.batch_conv, c.priority, c.settings,
               (select count(*) from messages m where m.chat_id=c.id) as count,
               (select group_concat(status) from messages m where m.chat_id=c.id and m.role='model'
                  and m.status in ('queued','running','retrying','held')) as active,
               (select status from messages m where m.chat_id=c.id and m.role='model'
                  order by seq desc limit 1) as last_status
             from chats c {filter} order by c.updated desc"
        );
        self.db.with(|c| {
            let mut stmt = c.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                let settings = obj(r.get("settings")?);
                let active: String = r.get::<_, Option<String>>("active")?.unwrap_or_default();
                let active: Vec<&str> = active.split(',').collect();
                let last_status: Option<String> = r.get("last_status")?;
                let state = ["running", "retrying", "queued", "held"]
                    .into_iter()
                    .find(|s| active.contains(s))
                    .map(str::to_string)
                    .or_else(|| last_status.clone())
                    .unwrap_or_else(|| "empty".into());
                let provider = settings
                    .get("provider")
                    .filter(|v| jardin_core::json::truthy(Some(v)))
                    .map(crate::util::py::py_str)
                    .unwrap_or_else(|| "aistudio".into());
                Ok(ChatSummary {
                    id: r.get("id")?,
                    title: r.get::<_, Option<String>>("title")?.unwrap_or_default(),
                    created: r.get::<_, Option<f64>>("created")?.unwrap_or(0.0),
                    updated: r.get::<_, Option<f64>>("updated")?.unwrap_or(0.0),
                    batch_id: r.get("batch_id")?,
                    batch_conv: r.get("batch_conv")?,
                    priority: r.get::<_, Option<i64>>("priority")?.unwrap_or(0),
                    count: r.get("count")?,
                    last_status,
                    provider,
                    model: settings.get("model").cloned().unwrap_or(Value::Null),
                    state,
                })
            })?;
            rows.collect()
        })
    }

    pub fn chat_create(
        &self,
        title: &str,
        settings: &Map<String, Value>,
        batch_id: Option<&str>,
        batch_conv: Option<&str>,
        priority: i64,
    ) -> Result<Chat> {
        let id = jardin_core::ids::new_id();
        let t = self.now();
        self.db.exec(
            "insert into chats(id,title,created,updated,settings,batch_id,batch_conv,priority) values(?,?,?,?,?,?,?,?)",
            params![id, title, t, t, Value::Object(settings.clone()).to_string(), batch_id, batch_conv, priority],
        )?;
        self.chat(&id)?.context("the chat just made is gone")
    }

    /// Changes a chat's title and/or settings (and marks it updated).
    pub fn chat_update(
        &self,
        id: &str,
        title: Option<&str>,
        settings: Option<&Map<String, Value>>,
    ) -> Result<Option<Chat>> {
        let t = self.now();
        self.db.tx(|tx| {
            if let Some(title) = title {
                tx.execute("update chats set title=? where id=?", params![title, id])?;
            }
            if let Some(s) = settings {
                tx.execute(
                    "update chats set settings=? where id=?",
                    params![Value::Object(s.clone()).to_string(), id],
                )?;
            }
            tx.execute("update chats set updated=? where id=?", params![t, id])?;
            Ok(())
        })?;
        self.chat(id)
    }

    pub fn touch(&self, id: &str) -> Result<()> {
        self.db.exec(
            "update chats set updated=? where id=?",
            params![self.now(), id],
        )?;
        Ok(())
    }

    pub fn chat_delete(&self, id: &str) -> Result<()> {
        self.db.tx(|tx| {
            tx.execute("delete from messages where chat_id=?", [id])?;
            tx.execute("delete from chats where id=?", [id])?;
            Ok(())
        })
    }

    // ------------------------------------------------------------ messages

    pub fn messages(&self, chat_id: &str) -> Result<Vec<Message>> {
        self.db.with(|c| {
            let mut stmt = c.prepare("select * from messages where chat_id=? order by seq")?;
            let rows = stmt.query_map([chat_id], message_of)?;
            rows.collect()
        })
    }

    pub fn message(&self, id: &str) -> Result<Option<Message>> {
        self.db.with(|c| {
            c.query_row("select * from messages where id=?", [id], message_of)
                .optional()
        })
    }

    /// Adds a message at the end of its chat. Its `seq` is the chat's next, worked out in the
    /// insert itself, so messages added at the same moment never share one.
    pub fn message_add(
        &self,
        chat_id: &str,
        role: Role,
        text: &str,
        attachments: &[String],
        status: Status,
        meta: &Map<String, Value>,
    ) -> Result<Message> {
        let id = jardin_core::ids::new_id();
        let t = self.now();
        let attachments = serde_json::to_string(attachments)?;
        let meta = Value::Object(meta.clone()).to_string();
        self.db.tx(|tx| {
            tx.execute(
                "insert into messages(id,chat_id,seq,role,text,attachments,status,meta,created,updated)
                 select ?1, ?2, coalesce(max(seq), 0) + 1, ?3, ?4, ?5, ?6, ?7, ?8, ?8 from messages where chat_id=?2",
                params![id, chat_id, role.as_str(), text, attachments, status.as_str(), meta, t],
            )?;
            tx.execute("update chats set updated=? where id=?", params![t, chat_id])?;
            Ok(())
        })?;
        self.message(&id)?.context("the message just added is gone")
    }

    pub fn message_update(&self, id: &str, patch: MessagePatch) -> Result<Option<Message>> {
        let mut sets: Vec<&str> = Vec::new();
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        use rusqlite::types::Value as Sql;
        let text = |s: Option<String>| s.map(Sql::Text).unwrap_or(Sql::Null);
        if let Some(s) = patch.status {
            sets.push("status=?");
            args.push(Sql::Text(s.as_str().into()));
        }
        if let Some(t) = patch.text {
            sets.push("text=?");
            args.push(Sql::Text(t));
        }
        if let Some(a) = patch.attachments {
            sets.push("attachments=?");
            args.push(Sql::Text(serde_json::to_string(&a)?));
        }
        if let Some(e) = patch.error {
            sets.push("error=?");
            args.push(text(e));
        }
        if let Some(e) = patch.error_kind {
            sets.push("error_kind=?");
            args.push(text(e));
        }
        if let Some(n) = patch.tries {
            sets.push("tries=?");
            args.push(Sql::Integer(n));
        }
        if let Some(t) = patch.next_try_at {
            sets.push("next_try_at=?");
            args.push(t.map(Sql::Real).unwrap_or(Sql::Null));
        }
        if let Some(m) = patch.meta {
            sets.push("meta=?");
            args.push(Sql::Text(Value::Object(m).to_string()));
        }
        sets.push("updated=?");
        args.push(Sql::Real(self.now()));
        args.push(Sql::Text(id.into()));
        let sql = format!("update messages set {} where id=?", sets.join(","));
        self.db.exec(&sql, rusqlite::params_from_iter(args))?;
        self.message(id)
    }

    /// Deletes the chat's messages after `seq`; returns their ids.
    pub fn messages_delete_after(&self, chat_id: &str, seq: i64) -> Result<Vec<String>> {
        self.db.tx(|tx| {
            let ids: Vec<String> = {
                let mut stmt = tx.prepare("select id from messages where chat_id=? and seq>?")?;
                let rows = stmt.query_map(params![chat_id, seq], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            tx.execute(
                "delete from messages where chat_id=? and seq>?",
                params![chat_id, seq],
            )?;
            Ok(ids)
        })
    }

    /// Copies a chat's messages up to `upto` (its `seq`) into another chat, in one transaction:
    /// a fork. Each copy notes where it came from; answers still to run in the original aren't
    /// part of the copy's history, so they come over cancelled.
    pub fn copy_messages(&self, from: &str, to: &str, upto: i64) -> Result<()> {
        let source: Vec<Message> = self
            .messages(from)?
            .into_iter()
            .filter(|m| m.seq <= upto)
            .collect();
        let t = self.now();
        self.db.tx(|tx| {
            for (i, x) in source.iter().enumerate() {
                let mut meta = x.meta.clone();
                meta.insert("forked_from".into(), Value::String(x.id.clone()));
                meta.remove("attempts");
                let mut status = x.status;
                if status.pending() {
                    status = Status::Cancelled;
                    meta.insert("not_copied".into(), Value::Bool(true));
                }
                let (tries, error, error_kind) = match x.role {
                    Role::Model => (x.tries, x.error.clone(), x.error_kind.clone()),
                    Role::User => (0, None, None),
                };
                tx.execute(
                    "insert into messages(id,chat_id,seq,role,text,attachments,status,error,error_kind,tries,meta,created,updated)
                     values(?,?,?,?,?,?,?,?,?,?,?,?,?)",
                    params![
                        jardin_core::ids::new_id(),
                        to,
                        i as i64 + 1,
                        x.role.as_str(),
                        x.text,
                        serde_json::to_string(&x.attachments)?,
                        status.as_str(),
                        error,
                        error_kind,
                        tries,
                        Value::Object(meta).to_string(),
                        t,
                        t
                    ],
                )?;
            }
            tx.execute("update chats set updated=? where id=?", params![t, to])?;
            Ok(())
        })
    }

    pub fn message_delete(&self, id: &str) -> Result<()> {
        self.db.exec("delete from messages where id=?", [id])?;
        Ok(())
    }

    pub fn messages_with_status(&self, statuses: &[Status]) -> Result<Vec<Message>> {
        let sql = format!(
            "select * from messages where status in ({})",
            placeholders(statuses.len())
        );
        self.db.with(|c| {
            let mut stmt = c.prepare(&sql)?;
            let rows = stmt.query_map(
                rusqlite::params_from_iter(statuses.iter().map(|s| s.as_str())),
                message_of,
            )?;
            rows.collect()
        })
    }

    /// The answers the runner may take at time `t`, in the order it takes them: lower priority
    /// number first (your chats before batches), then the oldest; never one behind an earlier
    /// unfinished answer of its chat. Stops at the first one `wanted` accepts.
    pub fn runnable(
        &self,
        t: f64,
        mut wanted: impl FnMut(&Runnable) -> bool,
    ) -> Result<Option<Runnable>> {
        self.db.with(|c| {
            let mut stmt = c.prepare(
                "select m.*, c.settings as chat_settings from messages m join chats c on c.id=m.chat_id
                 where m.role='model' and (m.status='queued' or (m.status='retrying' and coalesce(m.next_try_at,0) <= ?))
                   and not exists (select 1 from messages e where e.chat_id=m.chat_id and e.role='model'
                                   and e.status in ('queued','running','retrying','held') and e.seq < m.seq)
                 order by c.priority, m.created",
            )?;
            let mut rows = stmt.query([t])?;
            while let Some(r) = rows.next()? {
                let settings = obj(r.get("chat_settings")?);
                let provider = settings.get("provider").and_then(Value::as_str).map(str::to_string);
                let candidate = Runnable { message: message_of(r)?, provider };
                if wanted(&candidate) {
                    return Ok(Some(candidate));
                }
            }
            Ok(None)
        })
    }

    /// The next answer to run at time `t`, whatever its site.
    pub fn next_runnable(&self, t: f64) -> Result<Option<Message>> {
        Ok(self.runnable(t, |_| true)?.map(|r| r.message))
    }

    /// When the next retry is due.
    pub fn next_wakeup(&self) -> Result<Option<f64>> {
        self.db.with(|c| {
            c.query_row(
                "select min(next_try_at) from messages where status='retrying'",
                [],
                |r| r.get(0),
            )
        })
    }

    /// How many answers are queued, running and retrying.
    pub fn queue_counts(&self) -> Result<Map<String, Value>> {
        self.db.with(|c| {
            let mut stmt = c.prepare(
                "select status, count(*) from messages where role='model' and status in ('queued','running','retrying') group by status",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            rows.map(|r| r.map(|(k, n)| (k, Value::from(n)))).collect()
        })
    }

    /// Runs that were in progress when the server stopped go back in the queue.
    pub fn recover_interrupted(&self) -> Result<Vec<String>> {
        let t = self.now();
        self.db.tx(|tx| {
            let ids: Vec<String> = {
                let mut stmt = tx.prepare("select id from messages where status='running'")?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            tx.execute(
                "update messages set status='retrying', next_try_at=?, error_kind='network',
                   error='Interrupted because the server stopped; trying again', updated=? where status='running'",
                params![t, t],
            )?;
            Ok(ids)
        })
    }

    // ------------------------------------------------------------ files

    /// Stores a file by its content. The same bytes again update the record: back in the list
    /// (under the newest name) if it was forgotten or came from elsewhere; uploads and outputs
    /// win over batch and tool origins.
    pub fn file_add(&self, name: &str, mime: &str, data: &[u8], origin: &str) -> Result<AddedFile> {
        let id = hex::encode(Sha256::digest(data))[..32].to_string();
        let path = self.root.join("files").join(&id);
        if !path.exists() {
            write_atomic(&path, data).with_context(|| format!("saving {}", path.display()))?;
        }
        let t = self.now();
        let size = data.len() as i64;
        let shared = SHARED.contains(&origin);
        self.db.tx(|tx| {
            let old: Option<(String, String)> = tx
                .query_row("select coalesce(name,''), coalesce(origin,'upload') from files where id=?", [&id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            match old {
                None => {
                    tx.execute(
                        "insert into files(id,name,type,size,created,origin,used) values(?,?,?,?,?,?,?)",
                        params![id, name, mime, size, t, origin, t],
                    )?;
                }
                Some((old_name, old_origin)) => {
                    let new_origin = if shared || !SHARED.contains(&old_origin.as_str()) { origin } else { &old_origin };
                    let new_name = if shared { name } else { &old_name };
                    tx.execute(
                        "update files set name=?, type=?, origin=?, used=?, forgotten=null where id=?",
                        params![new_name, mime, new_origin, t, id],
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(AddedFile {
            id,
            name: name.into(),
            mime: mime.into(),
            size,
            origin: origin.into(),
        })
    }

    pub fn files_used(&self, ids: &[String]) -> Result<()> {
        let t = self.now();
        self.db.tx(|tx| {
            for id in ids {
                tx.execute("update files set used=? where id=?", params![t, id])?;
            }
            Ok(())
        })
    }

    /// Your uploads and the files answers wrote, most recently used first.
    pub fn recent_files(&self, limit: i64) -> Result<Vec<FileRec>> {
        self.db.with(|c| {
            let mut stmt = c.prepare(
                "select * from files where origin in ('upload','output') and forgotten is null
                 order by coalesce(used, created) desc limit ?",
            )?;
            let rows = stmt.query_map([limit], file_of)?;
            rows.collect()
        })
    }

    /// Deletes a file's bytes. Messages that had it keep its name, shown as forgotten.
    pub fn file_forget(&self, id: &str) -> Result<bool> {
        if self.file(id)?.is_none() {
            return Ok(false);
        }
        let _ = std::fs::remove_file(self.file_path(id));
        self.db.exec(
            "update files set forgotten=? where id=?",
            params![self.now(), id],
        )?;
        Ok(true)
    }

    pub fn file(&self, id: &str) -> Result<Option<FileRec>> {
        self.db.with(|c| {
            c.query_row("select * from files where id=?", [id], file_of)
                .optional()
        })
    }

    /// Where a file's bytes are. Ids are hex, so this never leaves `files/`; anything else is
    /// refused by giving a path that can't exist.
    fn file_path(&self, id: &str) -> PathBuf {
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            self.root.join("files").join(id)
        } else {
            self.root.join("files").join("-invalid-")
        }
    }

    pub fn file_bytes(&self, id: &str) -> Result<Vec<u8>> {
        let p = self.file_path(id);
        std::fs::read(&p).with_context(|| format!("reading {}", p.display()))
    }

    pub fn file_exists(&self, id: &str) -> bool {
        self.file_path(id).is_file()
    }

    /// The files with these ids that exist, in that order.
    pub fn files(&self, ids: &[String]) -> Result<Vec<FileRec>> {
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(f) = self.file(id)? {
                out.push(f);
            }
        }
        Ok(out)
    }

    pub fn public_files(&self, ids: &[String]) -> Result<Vec<PublicFile>> {
        Ok(self.files(ids)?.iter().map(PublicFile::from).collect())
    }

    // ------------------------------------------------------------ batches

    pub fn batch_add(
        &self,
        name: &str,
        title: &str,
        manifest: &Value,
        warnings: &[String],
        archive: &[u8],
        settings: &Map<String, Value>,
    ) -> Result<Batch> {
        let id = jardin_core::ids::new_id();
        let path = self.batch_path(&id);
        write_atomic(&path, archive).with_context(|| format!("saving {}", path.display()))?;
        self.db.exec(
            "insert into batches(id,name,title,created,manifest,warnings,settings) values(?,?,?,?,?,?,?)",
            params![
                id,
                name,
                title,
                self.now(),
                manifest.to_string(),
                serde_json::to_string(warnings)?,
                Value::Object(settings.clone()).to_string()
            ],
        )?;
        self.batch(&id)?.context("the batch just added is gone")
    }

    fn batch_path(&self, id: &str) -> PathBuf {
        self.root.join("batches").join(format!("{id}.enc"))
    }

    pub fn batch(&self, id: &str) -> Result<Option<Batch>> {
        self.db.with(|c| {
            c.query_row("select * from batches where id=?", [id], batch_of)
                .optional()
        })
    }

    pub fn batch_set_title(&self, id: &str, title: &str) -> Result<()> {
        self.db
            .exec("update batches set title=? where id=?", params![title, id])?;
        Ok(())
    }

    /// A batch's settings, copied to every chat in it.
    pub fn batch_set_settings(&self, id: &str, settings: &Map<String, Value>) -> Result<()> {
        let text = Value::Object(settings.clone()).to_string();
        let t = self.now();
        self.db.tx(|tx| {
            tx.execute(
                "update batches set settings=? where id=?",
                params![text, id],
            )?;
            tx.execute(
                "update chats set settings=?, updated=? where batch_id=?",
                params![text, t, id],
            )?;
            Ok(())
        })
    }

    /// Moves the batch's answers in `from` to `to` (starting or pausing a batch); their ids.
    pub fn batch_move(&self, id: &str, from: &[Status], to: Status) -> Result<Vec<String>> {
        let sql = format!(
            "select m.id from messages m join chats c on c.id=m.chat_id
             where c.batch_id=? and m.role='model' and m.status in ({})",
            placeholders(from.len())
        );
        let t = self.now();
        self.db.tx(|tx| {
            let ids: Vec<String> = {
                let mut stmt = tx.prepare(&sql)?;
                let mut args: Vec<&str> = vec![id];
                args.extend(from.iter().map(|s| s.as_str()));
                let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for mid in &ids {
                tx.execute(
                    "update messages set status=?, next_try_at=null, updated=? where id=?",
                    params![to.as_str(), t, mid],
                )?;
            }
            Ok(ids)
        })
    }

    pub fn batch_archive(&self, id: &str) -> Result<Vec<u8>> {
        let p = self.batch_path(id);
        std::fs::read(&p).with_context(|| format!("reading {}", p.display()))
    }

    /// Every batch, newest first.
    pub fn batches(&self) -> Result<Vec<Batch>> {
        self.db.with(|c| {
            let mut stmt = c.prepare("select * from batches order by created desc")?;
            let rows = stmt.query_map([], batch_of)?;
            rows.collect()
        })
    }

    /// The state of each conversation's batch answer (its first model message), and `total`.
    pub fn batch_counts(&self, id: &str) -> Result<Map<String, Value>> {
        self.db.with(|c| {
            let mut out = Map::new();
            let mut stmt = c.prepare(
                "select m.status, count(*) from chats c join messages m on m.id = (
                   select id from messages where chat_id=c.id and role='model' order by seq limit 1)
                 where c.batch_id=? group by m.status",
            )?;
            let rows =
                stmt.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for r in rows {
                let (k, n) = r?;
                out.insert(k, Value::from(n));
            }
            let total: i64 =
                c.query_row("select count(*) from chats where batch_id=?", [id], |r| {
                    r.get(0)
                })?;
            out.insert("total".into(), Value::from(total));
            Ok(out)
        })
    }

    /// A batch's chats, by conversation id.
    pub fn batch_chats(&self, id: &str) -> Result<Vec<Chat>> {
        self.db.with(|c| {
            let mut stmt = c.prepare("select * from chats where batch_id=? order by batch_conv")?;
            let rows = stmt.query_map([id], chat_of)?;
            rows.collect()
        })
    }

    /// Deletes a batch with its chats and archive; the chats' ids.
    pub fn batch_delete(&self, id: &str) -> Result<Vec<String>> {
        let ids: Vec<String> = self.batch_chats(id)?.into_iter().map(|c| c.id).collect();
        self.db.tx(|tx| {
            for cid in &ids {
                tx.execute("delete from messages where chat_id=?", [cid])?;
            }
            tx.execute("delete from chats where batch_id=?", [id])?;
            tx.execute("delete from batches where id=?", [id])?;
            Ok(())
        })?;
        let _ = std::fs::remove_file(self.batch_path(id));
        Ok(ids)
    }

    // ------------------------------------------------------------ statistics

    /// Finished answers updated since `since`, for the usage statistics.
    pub fn stat_rows(&self, since: f64) -> Result<Vec<StatRow>> {
        self.db.with(|c| {
            let mut stmt = c.prepare(
                "select m.status, m.meta, m.updated, m.tries, length(m.text) as text_len, c.settings, c.batch_id
                 from messages m join chats c on c.id=m.chat_id
                 where m.role='model' and m.status in ('done','failed','cancelled') and m.updated >= ?",
            )?;
            let rows = stmt.query_map([since], |r| {
                let status: String = r.get(0)?;
                Ok(StatRow {
                    status: Status::parse(&status).ok_or_else(|| bad_value("status", status.clone()))?,
                    meta: obj(r.get(1)?),
                    updated: r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                    tries: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    text_len: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    settings: obj(r.get(5)?),
                    batch: r.get::<_, Option<String>>(6)?.is_some(),
                })
            })?;
            rows.collect()
        })
    }
}

#[cfg(test)]
mod tests;
