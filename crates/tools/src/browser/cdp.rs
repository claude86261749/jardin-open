//! The DevTools protocol over Chromium's pipe (`--remote-debugging-pipe`).
//!
//! Commands and answers are JSON messages ended by a NUL byte: we write to the browser's fd 3
//! and read its fd 4. There is no debugging port, so no other program on this computer (the
//! shell sandbox with a full network included) can connect to the browser and drive it.
//! Commands are typed with chromiumoxide's generated protocol types ([`Cdp::send`]). Answers
//! and events are read as JSON, taking only the fields needed: the browser is often newer than
//! the generated types, and a value they don't know (a new enum variant) must not make an
//! answer unreadable.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chromiumoxide_types::Command;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// An event the browser sent, with the session (page) it belongs to.
#[derive(Debug, Clone)]
pub struct Event {
    pub method: String,
    pub session: Option<String>,
    pub params: Value,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum CdpError {
    /// The browser answered with an error.
    #[error("{0}")]
    Protocol(String),
    #[error("the browser has closed")]
    Closed,
    #[error("the browser's answer isn't readable: {0}")]
    Decode(String),
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, CdpError>>>>>;

/// A connection to one browser.
pub struct Cdp {
    out: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    next: AtomicU64,
    closed: Arc<AtomicBool>,
}

/// Takes the answer's slot out of the table when the caller stops waiting (a timeout), so
/// nothing is left behind.
struct Waiting<'a> {
    pending: &'a Pending,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

impl Cdp {
    /// Starts reading and writing the pipe. Events arrive on the returned channel, in order.
    pub fn start(
        to_browser: tokio::net::unix::pipe::Sender,
        from_browser: tokio::net::unix::pipe::Receiver,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<Event>) {
        let (out, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (events, events_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));
        let mut w = to_browser;
        tokio::spawn(async move {
            while let Some(mut msg) = out_rx.recv().await {
                msg.push(0);
                if w.write_all(&msg).await.is_err() {
                    break;
                }
            }
        });
        let (p, c) = (pending.clone(), closed.clone());
        tokio::spawn(async move {
            let mut r = BufReader::with_capacity(1 << 20, from_browser);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match r.read_until(0, &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if buf.last() == Some(&0) {
                    buf.pop();
                }
                let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
                    continue;
                };
                if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                    let answer = match msg.get("error") {
                        Some(e) => Err(CdpError::Protocol(
                            e.get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("protocol error")
                                .to_string(),
                        )),
                        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    if let Some(tx) = p.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                        let _ = tx.send(answer);
                    }
                } else if let Some(method) = msg.get("method").and_then(Value::as_str) {
                    let _ = events.send(Event {
                        method: method.to_string(),
                        session: msg
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        params: msg.get("params").cloned().unwrap_or(Value::Null),
                    });
                }
            }
            c.store(true, Ordering::SeqCst);
            // Everyone still waiting learns that the browser is gone.
            for (_, tx) in p.lock().unwrap_or_else(|e| e.into_inner()).drain() {
                let _ = tx.send(Err(CdpError::Closed));
            }
        });
        (
            Arc::new(Self {
                out,
                pending,
                next: AtomicU64::new(1),
                closed,
            }),
            events_rx,
        )
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Sends a command (to a page's session, or to the browser) and waits for its answer.
    pub async fn call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        if self.is_closed() {
            return Err(CdpError::Closed);
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);
        let _waiting = Waiting {
            pending: &self.pending,
            id,
        };
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let bytes = serde_json::to_vec(&msg).map_err(|e| CdpError::Decode(e.to_string()))?;
        self.out.send(bytes).map_err(|_| CdpError::Closed)?;
        rx.await.map_err(|_| CdpError::Closed)?
    }

    /// A typed command (chromiumoxide's protocol types); the answer as JSON.
    pub async fn send<C: Command>(&self, session: Option<&str>, cmd: C) -> Result<Value, CdpError> {
        let method = cmd.identifier();
        let params = serde_json::to_value(&cmd).map_err(|e| CdpError::Decode(e.to_string()))?;
        self.call(session, &method, params).await
    }
}
