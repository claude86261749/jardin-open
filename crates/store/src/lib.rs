//! The database: one SQLite file (`state.db` in the data folder), shared by every crate.
//!
//! - **One connection behind a mutex.** Every statement and every transaction runs alone, so
//!   a transaction never has another thread's statements in the middle of it (the old server
//!   shared one connection between threads without a lock). Keep calls short; long work goes
//!   outside the closure.
//! - **Versioned migrations per module.** Each crate owns its tables and registers its steps
//!   with [`Db::migrate`]; `schema_versions` records how far each module got. Step 1 of each
//!   module is written to accept a database the Python server made (`create table if not
//!   exists`, then [`ensure_column`]), so existing data folders open as they are.
//! - Rows come back as JSON objects ([`Db::q`]) for code that mirrors the stored JSON, or
//!   through rusqlite directly ([`Db::with`]) for typed code.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Params, Transaction};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

pub use rusqlite;
pub use rusqlite::params;

pub type Row = Map<String, Value>;

/// A migration step: SQL to run, or code for what SQL alone can't say.
pub enum Step {
    Sql(&'static str),
    Code(fn(&Transaction) -> rusqlite::Result<()>),
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

impl Db {
    /// Opens (or makes) the database file.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        Self::setup(conn)
    }

    /// A database in memory, for tests.
    pub fn memory() -> Result<Self> {
        Self::setup(Connection::open_in_memory()?)
    }

    fn setup(conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "wal")?;
        conn.pragma_update(None, "foreign_keys", "on")?;
        conn.execute_batch(
            "create table if not exists kv(key text primary key, value text);
             create table if not exists schema_versions(module text primary key, version integer not null);",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic inside a closure leaves the connection usable: SQLite rolls back what was open.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` with the connection, alone.
    pub fn with<R>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R> {
        Ok(f(&self.lock())?)
    }

    /// Runs `f` in a transaction, alone: committed if it returns Ok, rolled back otherwise.
    pub fn tx<R>(&self, f: impl FnOnce(&Transaction) -> Result<R>) -> Result<R> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let r = f(&tx)?;
        tx.commit()?;
        Ok(r)
    }

    /// Rows as JSON objects (column name to value).
    pub fn q(&self, sql: &str, params: impl Params) -> Result<Vec<Row>> {
        let conn = self.lock();
        query_json(&conn, sql, params)
    }

    /// The first row, if any.
    pub fn q1(&self, sql: &str, params: impl Params) -> Result<Option<Row>> {
        Ok(self.q(sql, params)?.into_iter().next())
    }

    pub fn exec(&self, sql: &str, params: impl Params) -> Result<usize> {
        Ok(self.lock().execute(sql, params)?)
    }

    // ------------------------------------------------------------ kv

    /// A stored setting, as JSON (None when there's no such key).
    pub fn kv_json(&self, key: &str) -> Result<Option<Value>> {
        let text: Option<String> = self.with(|c| {
            c.query_row("select value from kv where key=?", [key], |r| r.get(0))
                .map(Some)
                .or_else(|e| {
                    if e == rusqlite::Error::QueryReturnedNoRows {
                        Ok(None)
                    } else {
                        Err(e)
                    }
                })
        })?;
        Ok(match text {
            Some(t) => {
                Some(serde_json::from_str(&t).with_context(|| format!("kv {key} isn't JSON"))?)
            }
            None => None,
        })
    }

    /// A stored setting, typed; None when missing, null, or of another shape.
    pub fn kv_get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        match self.kv_json(key) {
            Ok(Some(v)) if !v.is_null() => serde_json::from_value(v).ok(),
            _ => None,
        }
    }

    pub fn kv_set(&self, key: &str, value: &impl Serialize) -> Result<()> {
        let text = serde_json::to_string(value)?;
        self.exec(
            "insert into kv(key,value) values(?,?) on conflict(key) do update set value=excluded.value",
            params![key, text],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------ migrations

    /// Brings `module`'s tables up to date: runs the steps after the last one recorded, each in
    /// a transaction of its own, and records it.
    pub fn migrate(&self, module: &str, steps: &[Step]) -> Result<()> {
        let mut conn = self.lock();
        let done: i64 = conn
            .query_row(
                "select version from schema_versions where module=?",
                [module],
                |r| r.get(0),
            )
            .or_else(|e| {
                if e == rusqlite::Error::QueryReturnedNoRows {
                    Ok(0)
                } else {
                    Err(e)
                }
            })?;
        for (i, step) in steps.iter().enumerate().skip(done as usize) {
            let version = i as i64 + 1;
            let tx = conn.transaction()?;
            match step {
                Step::Sql(sql) => tx.execute_batch(sql),
                Step::Code(f) => f(&tx),
            }
            .with_context(|| format!("migrating {module} to version {version}"))?;
            tx.execute(
                "insert into schema_versions(module, version) values(?, ?)
                 on conflict(module) do update set version=excluded.version",
                params![module, version],
            )?;
            tx.commit()?;
            tracing::info!(module, version, "database migrated");
        }
        Ok(())
    }
}

/// Adds a column if the table doesn't have it (for databases the old server made).
pub fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    decl: &str,
) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(&format!("pragma table_info({table})"))?;
    let has = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(|r| r.ok())
        .any(|c| c == column);
    if !has {
        conn.execute_batch(&format!("alter table {table} add column {column} {decl}"))?;
    }
    Ok(())
}

/// Rows of any query as JSON objects.
pub fn query_json(conn: &Connection, sql: &str, params: impl Params) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare(sql)?;
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let mut rows = stmt.query(params)?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let mut m = Map::with_capacity(names.len());
        for (i, n) in names.iter().enumerate() {
            m.insert(n.clone(), value_of(r.get_ref(i)?));
        }
        out.push(m);
    }
    Ok(out)
}

fn value_of(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv_round_trip() {
        let db = Db::memory().unwrap();
        assert_eq!(db.kv_json("x").unwrap(), None);
        db.kv_set("x", &serde_json::json!({"a": 1})).unwrap();
        assert_eq!(db.kv_json("x").unwrap(), Some(serde_json::json!({"a": 1})));
        db.kv_set("x", &Value::Null).unwrap();
        assert_eq!(db.kv_get::<Value>("x"), None);
    }

    #[test]
    fn migrations_run_once_and_in_order() {
        let db = Db::memory().unwrap();
        let steps = [
            Step::Sql("create table if not exists t(a text)"),
            Step::Code(|tx| ensure_column(tx, "t", "b", "integer not null default 0")),
        ];
        db.migrate("m", &steps).unwrap();
        db.migrate("m", &steps).unwrap();
        db.exec("insert into t(a) values('x')", []).unwrap();
        let rows = db.q("select a, b from t", []).unwrap();
        assert_eq!(rows[0]["b"], Value::from(0));
        let v: i64 = db
            .with(|c| {
                c.query_row(
                    "select version from schema_versions where module='m'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(v, 2);
    }

    #[test]
    fn a_failed_transaction_leaves_nothing() {
        let db = Db::memory().unwrap();
        db.exec("create table t(a integer)", []).unwrap();
        let r: Result<()> = db.tx(|tx| {
            tx.execute("insert into t values(1)", [])?;
            anyhow::bail!("no")
        });
        assert!(r.is_err());
        assert!(db.q("select * from t", []).unwrap().is_empty());
    }
}
