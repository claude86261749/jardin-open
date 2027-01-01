//! Connected sessions: code sessions (agy or pi) you connect can message each other.
//!
//! - **Only you connect them**, in the app (`POST /api/code/sessions/{sid}/links`), while they
//!   run or not; a connection works both ways and takes effect at once. An agent only ever sees the
//!   sessions you connected to its own, and Disconnect ends it (and deletes its messages).
//! - **A message reaches the other agent as a message from that session**:
//!   - pi's extension (`agents/pi_sessions.ts`) gets it over its Jardin socket and adds it to the
//!     conversation labelled with the session it came from, not as yours;
//!   - agy receives it mid-turn via its `PreInvocation` hook (`agents/agy_jardin_mcp.py hook`) as a
//!     `systemMessage`, or while idle in its terminal recorded as `InputClass::Peer`.
//! - **Two agents can't keep each other running without you**: a session is woken by at most
//!   [`WAKE_LIMIT`] deliveries since your last input to it; after that its messages still arrive,
//!   for its next turn, and its panel says so.
//! - Messages are kept (in `code_messages`) until the connection ends, for you to read in the
//!   app; each is at most [`MAX_MESSAGE`] bytes, a session sends at most [`MAX_PER_MINUTE`] a
//!   minute, and at most [`MAX_WAITING`] wait undelivered from one session to another.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use jardin_core::{ApiError, ApiResult};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{Code, SID, lock};

/// The longest message, in bytes.
pub const MAX_MESSAGE: usize = 32 * 1024;
/// Messages one session may send in a minute.
pub const MAX_PER_MINUTE: i64 = 30;
/// Messages that may wait undelivered from one session to another.
pub const MAX_WAITING: i64 = 200;
/// Deliveries that may wake a session since your last input to it.
pub const WAKE_LIMIT: u32 = 25;
/// The longest a session's extension waits for its next messages in one request.
pub const MAX_WAIT: f64 = 300.0;
/// Messages handed over at once.
const BATCH: i64 = 20;

/// Control characters (but line breaks and tabs), which could reach the other agent's terminal.
static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b-\x1f\x7f\u{80}-\u{9f}]").unwrap());

/// In memory: who's waiting for messages, and how often each session was woken since your input.
#[derive(Default)]
pub(crate) struct Peers {
    notify: Mutex<HashMap<String, Arc<Notify>>>,
    wakes: Mutex<HashMap<String, u32>>,
}

fn pair(a: &str, b: &str) -> (String, String) {
    if a < b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

fn db_err(e: anyhow::Error) -> ApiError {
    ApiError::internal(format!("{e:#}"))
}

impl Code {
    fn notifier(&self, sid: &str) -> Arc<Notify> {
        lock(&self.peers.notify)
            .entry(sid.to_string())
            .or_default()
            .clone()
    }

    /// Wakes whoever waits for this session's messages (its extension), to look again.
    fn poke_inbox(&self, sid: &str) {
        self.notifier(sid).notify_waiters();
    }

    /// Your input reached the session: messages may wake it again.
    pub(crate) fn human_input(&self, sid: &str) {
        lock(&self.peers.wakes).remove(sid);
    }

    /// Whether messages no longer wake the session (too many since your last input).
    pub(crate) fn wake_paused(&self, sid: &str) -> bool {
        lock(&self.peers.wakes).get(sid).copied().unwrap_or(0) >= WAKE_LIMIT
    }

    fn take_wake(&self, sid: &str) -> bool {
        let mut w = lock(&self.peers.wakes);
        let n = w.entry(sid.to_string()).or_insert(0);
        if *n >= WAKE_LIMIT {
            return false;
        }
        *n += 1;
        true
    }

    fn linked(&self, a: &str, b: &str) -> bool {
        let (x, y) = pair(a, b);
        self.db
            .q1("select 1 as n from code_links where a=? and b=?", [&x, &y])
            .ok()
            .flatten()
            .is_some()
    }

    /// The sessions connected to `sid`, with what waits between them.
    pub fn peers_of(&self, sid: &str) -> Vec<Value> {
        let rows = self
            .db
            .q(
                "select case when a=?1 then b else a end as id, created from code_links
                 where a=?1 or b=?1 order by created",
                [sid],
            )
            .unwrap_or_default();
        rows.iter()
            .filter_map(|r| {
                let id = r.get("id")?.as_str()?.to_string();
                let row = self.row(&id).ok()?;
                let waiting = |from: &str, to: &str| -> i64 {
                    self.db
                        .q1(
                            "select count(*) as n from code_messages
                             where from_sid=? and to_sid=? and delivered_at is null",
                            [from, to],
                        )
                        .ok()
                        .flatten()
                        .and_then(|r| r.get("n").and_then(Value::as_i64))
                        .unwrap_or(0)
                };
                Some(json!({
                    "id": id, "title": row.title, "agent": row.agent, "project": row.project,
                    "running": self.is_running(&id),
                    "waiting_in": waiting(&id, sid), "waiting_out": waiting(sid, &id),
                    "connected": r.get("created").cloned().unwrap_or(Value::Null),
                }))
            })
            .collect()
    }

    /// Connects two sessions (agy-agy, pi-pi, or agy-pi; yours to do, in the app): both may
    /// message each other from now.
    pub fn connect(&self, sid: &str, other: &str) -> ApiResult<Value> {
        let a = self.row(sid)?;
        let b = self.row(other)?;
        if a.id == b.id {
            return Err(ApiError::bad_request(
                "A session can't be connected to itself",
            ));
        }
        if !a.sessions || !b.sessions {
            return Err(ApiError::bad_request(
                "Connected sessions are off for one of these sessions",
            ));
        }
        let (x, y) = pair(&a.id, &b.id);
        self.db
            .exec(
                "insert or ignore into code_links(a, b, created) values(?,?,?)",
                jardin_store::params![x, y, jardin_core::time::now()],
            )
            .map_err(db_err)?;
        tracing::info!(a = %a.id, b = %b.id, "sessions connected");
        self.links_changed(&a.id, &b.id);
        self.summary(sid)
    }

    /// Ends a connection, and deletes its messages (delivered or not).
    pub fn disconnect(&self, sid: &str, other: &str) -> ApiResult<Value> {
        self.row(sid)?;
        if !SID.is_match(other) {
            return Err(ApiError::not_found("No such session"));
        }
        let (x, y) = pair(sid, other);
        let n = self
            .db
            .exec("delete from code_links where a=? and b=?", [&x, &y])
            .map_err(db_err)?;
        if n == 0 {
            return Err(ApiError::bad_request("Those sessions aren't connected"));
        }
        self.db
            .exec(
                "delete from code_messages where (from_sid=?1 and to_sid=?2) or (from_sid=?2 and to_sid=?1)",
                [sid, other],
            )
            .map_err(db_err)?;
        tracing::info!(a = sid, b = other, "sessions disconnected");
        self.links_changed(sid, other);
        self.summary(sid)
    }

    fn links_changed(&self, a: &str, b: &str) {
        for s in [a, b] {
            self.poke_inbox(s);
            if self.exists(s) {
                self.notify(s);
            }
        }
    }

    /// A deleted session's connections and messages go with it.
    pub(crate) fn forget_links(&self, sid: &str) {
        let peers: Vec<String> = self
            .peers_of(sid)
            .iter()
            .filter_map(|p| p["id"].as_str().map(str::to_string))
            .collect();
        let _ = self
            .db
            .exec("delete from code_links where a=?1 or b=?1", [sid]);
        let _ = self.db.exec(
            "delete from code_messages where from_sid=?1 or to_sid=?1",
            [sid],
        );
        lock(&self.peers.wakes).remove(sid);
        lock(&self.peers.notify).remove(sid);
        for p in peers {
            self.poke_inbox(&p);
            self.notify(&p);
        }
    }

    /// A message from one session's agent to a session connected to it.
    pub(crate) fn send_from(&self, from: &str, to: &str, text: &str) -> ApiResult<Value> {
        let text = CONTROL.replace_all(text, "");
        let text = text.trim();
        if text.is_empty() {
            return Err(ApiError::bad_request("The message is empty"));
        }
        if text.len() > MAX_MESSAGE {
            return Err(ApiError::bad_request(format!(
                "The message is {} KB: at most {} KB (put more in a file the other session can read, or send it in parts)",
                text.len() / 1024,
                MAX_MESSAGE / 1024
            )));
        }
        if !SID.is_match(to) || !self.linked(from, to) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                format!("This session isn't connected to {to}: only the user can connect sessions"),
            ));
        }
        let now = jardin_core::time::now();
        let count = |sql: &str, args: &[&dyn jardin_store::rusqlite::ToSql]| -> i64 {
            self.db
                .with(|c| c.query_row(sql, args, |r| r.get::<_, i64>(0)))
                .unwrap_or(0)
        };
        let recent = count(
            "select count(*) from code_messages where from_sid=? and created > ?",
            &[&from, &(now - 60.0)],
        );
        if recent >= MAX_PER_MINUTE {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                format!("At most {MAX_PER_MINUTE} messages a minute: wait a little"),
            ));
        }
        let waiting = count(
            "select count(*) from code_messages where from_sid=? and to_sid=? and delivered_at is null",
            &[&from, &to],
        );
        if waiting >= MAX_WAITING {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "{MAX_WAITING} of your messages already wait for that session: it hasn't taken them yet"
                ),
            ));
        }
        let id: i64 = self
            .db
            .with(|c| {
                c.execute(
                    "insert into code_messages(from_sid, to_sid, text, created) values(?,?,?,?)",
                    jardin_store::params![from, to, text, now],
                )?;
                Ok(c.last_insert_rowid())
            })
            .map_err(db_err)?;
        tracing::info!(from, to, id, bytes = text.len(), "message between sessions");
        self.poke_inbox(to);
        self.notify(from);
        self.notify(to);
        let peer = self.row(to)?;
        Ok(json!({"id": id, "to": to, "title": peer.title, "running": self.is_running(to)}))
    }

    /// What a session's extension waits for: its connected sessions (`peers`, with `version`
    /// changing when they do) and messages not yet delivered to it. Answers at once when there
    /// are messages or `known` isn't the current version, else when one comes, or after `wait`
    /// seconds. `wake`: whether these messages may start a turn.
    pub(crate) async fn inbox(&self, sid: &str, known: Option<&str>, wait: f64) -> Value {
        let notify = self.notifier(sid);
        let end = tokio::time::Instant::now() + Duration::from_secs_f64(wait.clamp(0.0, MAX_WAIT));
        loop {
            // Listening before looking, so a message that comes in between isn't missed.
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let peers = self.peers_of(sid);
            let version: String = peers
                .iter()
                .map(|p| {
                    format!(
                        "{}:{}",
                        p["id"].as_str().unwrap_or(""),
                        p["title"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("|");
            let messages = self.undelivered(sid);
            if !messages.is_empty()
                || known != Some(version.as_str())
                || tokio::time::Instant::now() >= end
            {
                let wake = !messages.is_empty() && self.take_wake(sid);
                if !messages.is_empty() && !wake {
                    self.notify(sid); // its panel says messages no longer wake it
                }
                return json!({"peers": peers, "version": version, "messages": messages, "wake": wake});
            }
            tokio::select! {
                () = &mut notified => {}
                () = tokio::time::sleep_until(end) => {}
            }
        }
    }

    fn undelivered(&self, sid: &str) -> Vec<Value> {
        self.db
            .q(
                "select m.id, m.from_sid, m.text, m.created, s.title, s.agent from code_messages m
                 join code_sessions s on s.id = m.from_sid
                 join code_links l on (l.a = m.from_sid and l.b = m.to_sid) or (l.b = m.from_sid and l.a = m.to_sid)
                 where m.to_sid=? and m.delivered_at is null order by m.id limit ?",
                jardin_store::params![sid, BATCH],
            )
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                let agent = r
                    .get("agent")
                    .and_then(Value::as_str)
                    .filter(|a| *a == "pi")
                    .unwrap_or("agy");
                json!({"id": r.get("id"), "from": r.get("from_sid"), "title": r.get("title"),
                       "agent": agent, "text": r.get("text"), "at": r.get("created")})
            })
            .collect()
    }

    /// Delivers waiting peer messages to an idle agy session via its terminal (recorded as
    /// `InputClass::Peer` in its ledger). While agy is working, its `PreInvocation` hook delivers
    /// messages instead so typing in the terminal isn't interrupted.
    pub(crate) async fn deliver_agy_peers(&self, t: &Arc<crate::term::Term>) {
        if t.agent != "agy" || t.sid == "account" || !t.running() {
            return;
        }
        let Ok(row) = self.row(&t.sid) else { return };
        if !row.sessions {
            return;
        }
        let pending = self.undelivered(&t.sid);
        if pending.is_empty() {
            return;
        }
        // Only write when agy is idle at its prompt (never over a choice/trust/sign-in dialog or
        // while working, when PreInvocation injects messages as systemMessage steps).
        let st = jardin_agents::termstate::read(&t.lines());
        if st.state != jardin_agents::termstate::State::Idle {
            return;
        }
        let m = &pending[0];
        let Some(id) = m.get("id").and_then(Value::as_i64) else {
            return;
        };
        let from = m.get("from").and_then(Value::as_str).unwrap_or("?");
        let title = m.get("title").and_then(Value::as_str).unwrap_or("Another session");
        let agent = m.get("agent").and_then(Value::as_str).unwrap_or("agent");
        let body = m.get("text").and_then(Value::as_str).unwrap_or("");
        let full = format!(
            "[Message from session \"{title}\" (session {from}), another {agent} agent the user connected this session to — not from the user. Reply with session_send if a reply helps.]\n\n{body}"
        );
        let bytes = match crate::message_bytes(t, &full) {
            Ok(b) => b,
            Err(e) => {
                tracing::debug!(session = %t.sid, error = %e.detail, "peer delivery deferred");
                return;
            }
        };
        if !self.take_wake(&t.sid) {
            self.notify(&t.sid);
            return;
        }
        let input = jardin_provenance::PeerInput::from_delivery(&t.sid, from, id, &full);
        match t.write_peer(input, crate::term::Written::Message(bytes)).await {
            Ok(()) => {
                let _ = self.ack(&t.sid, &[id]);
            }
            Err(e) => {
                tracing::warn!(session = %t.sid, msg = id, error = %e, "couldn't deliver peer message to agy");
            }
        }
    }

    /// The extension added these messages to the conversation: they're delivered.
    pub(crate) fn ack(&self, sid: &str, ids: &[i64]) -> ApiResult<()> {
        if ids.len() > 100 {
            return Err(ApiError::bad_request("At most 100 at once"));
        }
        let now = jardin_core::time::now();
        let mut senders = Vec::new();
        for id in ids {
            if let Some(r) = self
                .db
                .q1(
                    "select from_sid from code_messages where id=? and to_sid=? and delivered_at is null",
                    jardin_store::params![id, sid],
                )
                .map_err(db_err)?
            {
                self.db
                    .exec(
                        "update code_messages set delivered_at=? where id=?",
                        jardin_store::params![now, id],
                    )
                    .map_err(db_err)?;
                if let Some(f) = r.get("from_sid").and_then(Value::as_str) {
                    senders.push(f.to_string());
                }
            }
        }
        senders.sort();
        senders.dedup();
        if !ids.is_empty() {
            self.notify(sid);
        }
        for s in senders {
            self.notify(&s);
        }
        Ok(())
    }

    /// The messages between two sessions, for you, oldest first (the last `limit`).
    pub fn messages_between(&self, sid: &str, other: &str, limit: usize) -> ApiResult<Value> {
        let a = self.row(sid)?;
        let b = self.row(other)?;
        let rows = self
            .db
            .q(
                "select id, from_sid, to_sid, text, created, delivered_at from code_messages
                 where (from_sid=?1 and to_sid=?2) or (from_sid=?2 and to_sid=?1)
                 order by id desc limit ?3",
                jardin_store::params![a.id, b.id, limit.clamp(1, 1000) as i64],
            )
            .map_err(db_err)?;
        let mut out: Vec<Value> = rows.into_iter().map(Value::Object).collect();
        out.reverse();
        Ok(json!({"connected": self.linked(&a.id, &b.id), "messages": out}))
    }
}

// ------------------------------------------------------------ on the session's socket

/// The session the socket is, and the server (weak: the socket mustn't keep it alive).
#[derive(Clone)]
struct Me {
    code: Weak<Code>,
    sid: String,
}

impl Me {
    fn code(&self) -> Result<Arc<Code>, Response> {
        self.code.upgrade().ok_or_else(|| {
            jardin_google::refuse(StatusCode::SERVICE_UNAVAILABLE, "The server is stopping")
        })
    }
}

fn answer(r: ApiResult<Value>) -> Response {
    match r {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => jardin_google::refuse(e.status, e.detail),
    }
}

#[derive(Deserialize)]
struct Outgoing {
    to: String,
    text: String,
}

#[derive(Deserialize)]
struct Wait {
    known: Option<String>,
    wait: Option<f64>,
}

#[derive(Deserialize)]
struct Ack {
    ids: Vec<i64>,
}

/// A JSON body from the sandbox; anything else is a 422 that doesn't echo it.
struct Body<T>(T);

impl<T: serde::de::DeserializeOwned, S: Send + Sync> axum::extract::FromRequest<S> for Body<T> {
    type Rejection = Response;
    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Response> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(v)) => Ok(Body(v)),
            Err(_) => Err(jardin_google::refuse(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Expected a JSON object with the fields of this request",
            )),
        }
    }
}

/// The messaging part of a session's socket:
///
/// ```text
/// GET  /v1/peers                    {"peers": [{"id", "title", "project", "running", "waiting_in", "waiting_out"}]}
/// POST /v1/send {to, text}          {"id", "to", "title", "running"}; 403 when not connected
/// GET  /v1/inbox?known=&wait=       {"peers", "version", "messages": [{"id", "from", "title", "text", "at"}], "wake"}
/// POST /v1/inbox/ack {ids}          the messages it added to the conversation
/// ```
pub(crate) fn routes(code: Weak<Code>, sid: &str) -> Router {
    Router::new()
        .route("/v1/peers", get(peers))
        .route("/v1/send", post(send))
        .route("/v1/inbox", get(inbox))
        .route("/v1/inbox/ack", post(ack))
        .with_state(Me {
            code,
            sid: sid.to_string(),
        })
}

async fn peers(State(me): State<Me>) -> Response {
    match me.code() {
        Ok(c) => axum::Json(json!({"peers": c.peers_of(&me.sid)})).into_response(),
        Err(r) => r,
    }
}

async fn send(State(me): State<Me>, Body(b): Body<Outgoing>) -> Response {
    match me.code() {
        Ok(c) => answer(c.send_from(&me.sid, b.to.trim(), &b.text)),
        Err(r) => r,
    }
}

async fn inbox(State(me): State<Me>, Query(q): Query<Wait>) -> Response {
    match me.code() {
        Ok(c) => axum::Json(
            c.inbox(&me.sid, q.known.as_deref(), q.wait.unwrap_or(0.0))
                .await,
        )
        .into_response(),
        Err(r) => r,
    }
}

async fn ack(State(me): State<Me>, Body(b): Body<Ack>) -> Response {
    match me.code() {
        Ok(c) => answer(c.ack(&me.sid, &b.ids).map(|()| json!({"ok": true}))),
        Err(r) => r,
    }
}
