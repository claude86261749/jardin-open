//! The code sessions' tables: `code_sessions` and `code_projects`, as the Python server made
//! them, plus what the human-input check needs, and the sessions' alarms (`code_alarms`).

use jardin_store::{Db, Step, ensure_column};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const CREATE: &str = "
create table if not exists code_sessions(
  id text primary key, title text not null, title_auto integer not null default 1,
  created real, updated real, repos text not null default '[]', colab integer not null default 0,
  conversation text, state text not null default 'stopped', detail text, exit_code integer,
  last_active real);
create table if not exists code_projects(
  name text primary key, description text not null default '', repos text not null default '[]',
  created real, updated real);";

pub fn migrate(db: &Db) -> anyhow::Result<()> {
    db.migrate(
        "code",
        &[
            // 1: the Python server's tables, with the columns it added later.
            Step::Sql(CREATE),
            Step::Code(|tx| {
                for c in ["project", "account", "agent"] {
                    ensure_column(tx, "code_sessions", c, "text")?;
                }
                Ok(())
            }),
            // 2: the human-input check: since when the session's input log runs, and how many
            // inputs the agent received that nobody sent from this app.
            Step::Code(|tx| {
                ensure_column(tx, "code_sessions", "ledger_since", "real")?;
                ensure_column(
                    tx,
                    "code_sessions",
                    "unmatched_inputs",
                    "integer not null default 0",
                )
            }),
            // 3: alarms (alarms.rs): when each fires; what it types is in the session's ledger.
            Step::Sql(
                "create table if not exists code_alarms(
                   id text primary key, session text not null, text text not null,
                   every real not null, recurring integer not null, created real not null,
                   next_at real, set_seq integer not null, line_hash text not null,
                   state text not null default 'on', fired integer not null default 0,
                   last_at real, note text);
                 create index if not exists code_alarms_session on code_alarms(session, state);",
            ),
            // 4: pi's Google Drive tools, on or off per session (Colab uses `colab`).
            Step::Code(|tx| {
                ensure_column(tx, "code_sessions", "drive", "integer not null default 0")
            }),
            // 5: connected sessions (peers.rs): the connections you made (a < b), and the
            // messages between them until a connection ends.
            Step::Sql(
                "create table if not exists code_links(
                   a text not null, b text not null, created real not null,
                   primary key (a, b), check (a < b));
                 create table if not exists code_messages(
                   id integer primary key autoincrement, from_sid text not null, to_sid text not null,
                   text text not null, created real not null, delivered_at real);
                 create index if not exists code_messages_to on code_messages(to_sid, delivered_at);
                 create index if not exists code_messages_from on code_messages(from_sid, created);",
            ),
            // 6: Jardin's own features per session (pi's Exa, connected sessions, GitHub), and
            // its skills (a snapshot of the shared library's text when the session is made).
            Step::Code(|tx| {
                for (col, ddl) in [
                    ("exa", "integer not null default 1"),
                    ("sessions", "integer not null default 1"),
                    ("github", "integer not null default 1"),
                    ("skills", "text not null default '[]'"),
                ] {
                    ensure_column(tx, "code_sessions", col, ddl)?;
                }
                Ok(())
            }),
            // 7: a project's folder can be under one of the configured project roots
            // (JARDIN_PROJECT_ROOTS, e.g. a second disk); empty means the default root.
            Step::Code(|tx| ensure_column(tx, "code_projects", "root", "text not null default ''")),
            // 8: an alarm may repeat a fixed number of times (null: unlimited when recurring, once when not).
            Step::Code(|tx| ensure_column(tx, "code_alarms", "max_fires", "integer")),
        ],
    )?;
    // Sessions that were running when the server stopped are stopped now: nothing restarts on
    // its own.
    db.exec("update code_sessions set state='stopped', detail='The server restarted' where state != 'stopped'", [])?;
    Ok(())
}

/// A repository attached to a session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionRepo {
    pub name: String,
    pub base: String,
    pub base_sha: String,
    pub branch: String,
    /// `owner/repo` on GitHub (empty in rows from before GitHub).
    #[serde(default)]
    pub slug: String,
}

/// A row of `code_sessions`.
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub title_auto: bool,
    pub created: Option<f64>,
    pub updated: Option<f64>,
    pub repos: Vec<SessionRepo>,
    /// agy or pi: Colab's MCP (with short-lived access tokens from Jardin, or legacy credential file for agy).
    pub colab: bool,
    /// agy or pi: Jardin's Google Drive tools, with access tokens from the server.
    pub drive: bool,
    /// pi: Jardin's Exa Lite web search tool (when its key is set).
    pub exa: bool,
    /// agy or pi: messages with the sessions you connected it to (pi_sessions.ts / agy_jardin_mcp.py).
    pub sessions: bool,
    /// Either agent: GitHub over the session's socket (push credential and `pr`).
    pub github: bool,
    /// pi: Jardin's skills chosen for the session, as they were when it was made (snapshots:
    /// id, name, description, text). Empty: none.
    pub skills: Vec<Value>,
    pub conversation: Option<String>,
    pub state: String,
    pub detail: Option<String>,
    pub exit_code: Option<i64>,
    pub last_active: Option<f64>,
    pub project: Option<String>,
    pub account: Option<String>,
    pub agent: String,
    pub ledger_since: Option<f64>,
    pub unmatched_inputs: i64,
}

impl SessionRow {
    pub fn from_json(r: &serde_json::Map<String, Value>) -> Self {
        let s = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
        let f = |k: &str| r.get(k).and_then(Value::as_f64);
        let i = |k: &str| r.get(k).and_then(Value::as_i64);
        Self {
            id: s("id").unwrap_or_default(),
            title: s("title").unwrap_or_default(),
            title_auto: i("title_auto").unwrap_or(1) != 0,
            created: f("created"),
            updated: f("updated"),
            repos: s("repos")
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default(),
            colab: i("colab").unwrap_or(0) != 0,
            drive: i("drive").unwrap_or(0) != 0,
            exa: i("exa").unwrap_or(1) != 0,
            sessions: i("sessions").unwrap_or(1) != 0,
            github: i("github").unwrap_or(1) != 0,
            skills: s("skills")
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default(),
            conversation: s("conversation").filter(|c| !c.is_empty()),
            state: s("state").unwrap_or_else(|| "stopped".into()),
            detail: s("detail"),
            exit_code: i("exit_code"),
            last_active: f("last_active"),
            project: s("project").filter(|p| !p.is_empty()),
            account: s("account").filter(|a| !a.is_empty()),
            agent: s("agent")
                .filter(|a| a == "pi")
                .unwrap_or_else(|| "agy".into()),
            ledger_since: f("ledger_since"),
            unmatched_inputs: i("unmatched_inputs").unwrap_or(0),
        }
    }

    /// The row as the API shows it (the Python `dict(row)` with `repos` parsed).
    pub fn to_json(&self) -> serde_json::Map<String, Value> {
        let mut m = serde_json::Map::new();
        m.insert("id".into(), self.id.clone().into());
        m.insert("title".into(), self.title.clone().into());
        m.insert("title_auto".into(), i64::from(self.title_auto).into());
        m.insert("created".into(), self.created.into());
        m.insert("updated".into(), self.updated.into());
        m.insert(
            "repos".into(),
            serde_json::to_value(&self.repos).unwrap_or_default(),
        );
        m.insert("colab".into(), i64::from(self.colab).into());
        m.insert("drive".into(), i64::from(self.drive).into());
        m.insert("exa".into(), i64::from(self.exa).into());
        m.insert("sessions".into(), i64::from(self.sessions).into());
        m.insert("github".into(), i64::from(self.github).into());
        m.insert(
            "skills".into(),
            Value::Array(self.skills.iter().map(jardin_skills::brief).collect()),
        );
        m.insert("conversation".into(), self.conversation.clone().into());
        m.insert("state".into(), self.state.clone().into());
        m.insert("detail".into(), self.detail.clone().into());
        m.insert("exit_code".into(), self.exit_code.into());
        m.insert("last_active".into(), self.last_active.into());
        m.insert("project".into(), self.project.clone().into());
        m.insert("account".into(), self.account.clone().into());
        m.insert("agent".into(), self.agent.clone().into());
        m.insert("unmatched_inputs".into(), self.unmatched_inputs.into());
        m
    }
}

pub fn session(db: &Db, sid: &str) -> anyhow::Result<Option<SessionRow>> {
    Ok(db
        .q1("select * from code_sessions where id=?", [sid])?
        .map(|r| SessionRow::from_json(&r)))
}

pub fn session_ids(db: &Db) -> anyhow::Result<Vec<String>> {
    Ok(db
        .q("select id from code_sessions order by updated desc", [])?
        .into_iter()
        .filter_map(|r| r.get("id").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// Sets columns of a session (and `updated`). Column names are this crate's own, never a
/// request's.
pub fn set(db: &Db, sid: &str, cols: &[(&'static str, Value)]) -> anyhow::Result<()> {
    if sid == "account" || cols.is_empty() {
        return Ok(());
    }
    let mut sql = String::from("update code_sessions set ");
    let mut args: Vec<jardin_store::rusqlite::types::Value> = Vec::new();
    for (k, v) in cols {
        debug_assert!(k.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        sql.push_str(k);
        sql.push_str("=?, ");
        args.push(sql_value(v));
    }
    sql.push_str("updated=? where id=?");
    args.push(jardin_store::rusqlite::types::Value::Real(
        jardin_core::time::now(),
    ));
    args.push(jardin_store::rusqlite::types::Value::Text(sid.to_string()));
    db.exec(&sql, jardin_store::rusqlite::params_from_iter(args))?;
    Ok(())
}

pub fn sql_value(v: &Value) -> jardin_store::rusqlite::types::Value {
    use jardin_store::rusqlite::types::Value as V;
    match v {
        Value::Null => V::Null,
        Value::Bool(b) => V::Integer(i64::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .map(V::Integer)
            .unwrap_or_else(|| V::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => V::Text(s.clone()),
        other => V::Text(other.to_string()),
    }
}
