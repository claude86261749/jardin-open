//! The connection to the Firefox extension (`/ws/bridge`).
//!
//! The extension keeps no state: it runs one command per message and answers with the same id.
//! Its protocol is unchanged from the Python server's, so the same extension works with both:
//!
//! - server → extension: `{"id", "action", "args", "tabId"}` (a command), or a message it doesn't
//!   answer, such as `{"type": "config", "config": {...}}` ([`Bridge::push`]);
//! - extension → server: `{"id", "result"}` or `{"id", "error": "[kind] message"}`, and
//!   `{"type": "hello" | "event", ...}`, which go to [`Bridge::events`].
//!
//! Every failure is a [`BridgeError`] whose `kind` says what went wrong: `offline` (not
//! connected), `network` (the connection dropped or the extension didn't answer in time),
//! `tab`, `page`, `config`, `busy` (from the extension).
//!
//! The newest connection wins. Who may connect at all (the extension's pairing token) is the
//! server's check, made before [`Bridge::serve`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct BridgeError {
    pub kind: String,
    pub message: String,
}

impl BridgeError {
    pub fn new(kind: &str, message: impl Into<String>) -> Self {
        Self {
            kind: kind.to_string(),
            message: message.into(),
        }
    }
}

static KIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)^\[(\w+)\]\s*(.*)$").unwrap());

/// The extension's `"[kind] message"`; anything else is a `page` error.
pub fn parse_error(text: &str) -> BridgeError {
    match KIND.captures(text) {
        Some(c) => BridgeError::new(&c[1], &c[2]),
        None => BridgeError::new(
            "page",
            if text.is_empty() {
                "unknown error"
            } else {
                text
            },
        ),
    }
}

struct Pending {
    reply: oneshot::Sender<Result<Value, BridgeError>>,
    info: Value,
    generation: u64,
}

struct Conn {
    generation: u64,
    out: mpsc::UnboundedSender<Message>,
}

struct Inner {
    conn: Mutex<Option<Conn>>,
    pending: Mutex<HashMap<String, Pending>>,
    generation: AtomicU64,
    events: broadcast::Sender<Value>,
    connected: watch::Sender<bool>,
}

/// The extension's connection. Cheap to clone; every clone is the same connection.
#[derive(Clone)]
pub struct Bridge {
    inner: Arc<Inner>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self::new()
    }
}

impl Bridge {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(256);
        let (connected, _) = watch::channel(false);
        Self {
            inner: Arc::new(Inner {
                conn: Mutex::new(None),
                pending: Mutex::new(HashMap::new()),
                generation: AtomicU64::new(0),
                events,
                connected,
            }),
        }
    }

    pub fn connected(&self) -> bool {
        *self.inner.connected.borrow()
    }

    /// Changes of [`Bridge::connected`].
    pub fn watch_connected(&self) -> watch::Receiver<bool> {
        self.inner.connected.subscribe()
    }

    /// `hello` and `event` messages from the extension, as they come.
    pub fn events(&self) -> broadcast::Receiver<Value> {
        self.inner.events.subscribe()
    }

    /// What each pending command is (`{"action", "tab", "since", "timeout"}`), for diagnostics.
    pub fn pending_info(&self) -> Vec<Value> {
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|p| p.info.clone())
            .collect()
    }

    /// Runs `action` in the extension (in `tab_id`, if given) and returns its result.
    pub async fn command(
        &self,
        action: &str,
        args: Value,
        tab_id: Option<i64>,
        timeout: f64,
    ) -> Result<Value, BridgeError> {
        let (generation, out) = {
            let conn = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
            match conn.as_ref() {
                Some(c) => (c.generation, c.out.clone()),
                None => {
                    return Err(BridgeError::new(
                        "offline",
                        "The Firefox extension isn't connected",
                    ));
                }
            }
        };
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        let info = json!({"action": action, "tab": tab_id, "since": jardin_core::time::now(), "timeout": timeout});
        self.lock_pending().insert(
            id.clone(),
            Pending {
                reply: tx,
                info,
                generation,
            },
        );
        let args = if args.is_null() { json!({}) } else { args };
        let msg = json!({"id": id, "action": action, "args": args, "tabId": tab_id});
        if out.send(Message::Text(msg.to_string().into())).is_err() {
            self.lock_pending().remove(&id);
            return Err(BridgeError::new(
                "network",
                "Couldn't send to the extension: it disconnected",
            ));
        }
        let wait = Duration::from_secs_f64(timeout.max(0.0));
        let r = tokio::time::timeout(wait, rx).await;
        self.lock_pending().remove(&id);
        match r {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(BridgeError::new("network", "The extension disconnected")),
            Err(_) => Err(BridgeError::new(
                "network",
                format!(
                    "The extension didn't answer '{action}' within {}s",
                    fmt_secs(timeout)
                ),
            )),
        }
    }

    /// A message the extension doesn't answer (its selector overrides). Dropped when offline.
    pub fn push(&self, msg: Value) {
        if let Some(c) = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = c.out.send(Message::Text(msg.to_string().into()));
        }
    }

    fn lock_pending(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pending>> {
        self.inner.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail_pending(&self, generation: Option<u64>, reason: &str) {
        let mut pending = self.lock_pending();
        let ids: Vec<String> = pending
            .iter()
            .filter(|(_, p)| generation.is_none_or(|g| p.generation == g))
            .map(|(k, _)| k.clone())
            .collect();
        for id in ids {
            if let Some(p) = pending.remove(&id) {
                let _ = p.reply.send(Err(BridgeError::new("network", reason)));
            }
        }
    }

    /// Runs one extension connection until it closes. A newer connection replaces it.
    pub async fn serve(&self, socket: WebSocket) {
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (mut sink, mut stream) = socket.split();
        let (out, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let old = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(Conn { generation, out });
        if let Some(old) = old {
            self.fail_pending(Some(old.generation), "The extension reconnected");
            let _ = old.out.send(Message::Close(None));
        }
        self.inner.connected.send_replace(true);
        tracing::info!(generation, "the extension connected");

        let writer = tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                let close = matches!(m, Message::Close(_));
                if sink.send(m).await.is_err() || close {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        while let Some(frame) = stream.next().await {
            let text = match frame {
                Ok(Message::Text(t)) => t.to_string(),
                Ok(Message::Binary(b)) => String::from_utf8_lossy(&b).into_owned(),
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(_) => continue,
            };
            let Ok(msg) = serde_json::from_str::<Value>(&text) else {
                tracing::warn!("the extension sent something that isn't JSON; ignored");
                continue;
            };
            if let Some(id) = msg.get("id").and_then(Value::as_str) {
                let pending = self.lock_pending().remove(id);
                if let Some(p) = pending {
                    let r = match msg.get("error") {
                        Some(e) if !e.is_null() => Err(parse_error(
                            e.as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| e.to_string())
                                .as_str(),
                        )),
                        _ => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = p.reply.send(r);
                }
            } else if matches!(
                msg.get("type").and_then(Value::as_str),
                Some("event" | "hello")
            ) {
                let _ = self.inner.events.send(msg);
            }
        }

        writer.abort();
        let mut conn = self.inner.conn.lock().unwrap_or_else(|e| e.into_inner());
        if conn.as_ref().is_some_and(|c| c.generation == generation) {
            *conn = None;
            drop(conn);
            self.fail_pending(Some(generation), "The extension disconnected");
            self.inner.connected.send_replace(false);
            tracing::info!(generation, "the extension disconnected");
        }
    }
}

fn fmt_secs(s: f64) -> String {
    // As Python's `{timeout:g}`: 30 -> "30", 2.5 -> "2.5".
    let t = format!("{s}");
    t.strip_suffix(".0").map(str::to_string).unwrap_or(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_keep_their_kind() {
        let e = parse_error("[busy] AI Studio is running something");
        assert_eq!(
            (e.kind.as_str(), e.message.as_str()),
            ("busy", "AI Studio is running something")
        );
        let e = parse_error("something odd");
        assert_eq!(
            (e.kind.as_str(), e.message.as_str()),
            ("page", "something odd")
        );
        assert_eq!(parse_error("").message, "unknown error");
        assert_eq!(fmt_secs(30.0), "30");
        assert_eq!(fmt_secs(2.5), "2.5");
    }

    #[tokio::test]
    async fn offline_is_an_error_of_its_own() {
        let b = Bridge::new();
        let e = b
            .command("status", Value::Null, None, 1.0)
            .await
            .unwrap_err();
        assert_eq!(e.kind, "offline");
        assert!(!b.connected());
    }
}
