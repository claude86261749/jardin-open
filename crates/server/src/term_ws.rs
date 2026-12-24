//! `/ws/term/{sid}`: a code session's terminal and chat view, in a signed-in browser.
//!
//! **This is the only place a [`HumanInput`] is made.** The process's one [`IntentMinter`] lives
//! in [`TermWs`], which only this handler gets. Every frame a signed-in browser sends (keys
//! from xterm.js, a message from the chat view's Send, a click on an option, an alarm set in
//! the session's panel) becomes one input for this session, and the session writes it to the
//! agent's terminal and records it (an alarm: records it, and later types what it recorded, at
//! its times). Nothing else in the server can type into an agent: there is no other minter, and
//! the session types nothing without an input. A test in this crate checks that no other file
//! mints.
//!
//! Frames, as the old server had them: output as binary frames (the scrollback first);
//! `{"type":"input","data"}` keys, `{"type":"resize","cols","rows"}`, and for the chat view
//! `{"type":"message","text","id"}` and `{"type":"choose","index","question","label","id"}`,
//! and for the panel `{"type":"alarm","text","minutes","recurring","id"}`, each answered
//! `{"type":"done"|"refused","id",...}`. The session's own messages (`state`,
//! `steps`, `guard`, `exit`) come as JSON.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use jardin_code::Code;
use jardin_provenance::{HumanInput, InputClass, IntentMinter};
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// What the terminal WebSocket needs: the sessions, and the minter, which nothing else holds.
pub struct TermWs {
    code: Arc<Code>,
    minter: IntentMinter,
}

impl TermWs {
    pub fn new(code: Arc<Code>, minter: IntentMinter) -> Arc<TermWs> {
        Arc::new(TermWs { code, minter })
    }

    pub fn exists(&self, sid: &str) -> bool {
        self.code.exists(sid)
    }

    fn mint(&self, sid: &str, class: InputClass, data: Vec<u8>, client: &str) -> HumanInput {
        self.minter.mint(sid, class, data, client)
    }

    /// Runs one browser's connection to a session until it closes.
    pub async fn serve(self: Arc<Self>, socket: WebSocket, sid: String) {
        let client = format!("ui-{}", jardin_core::ids::token_hex(4));
        let (mut sink, mut stream) = socket.split();
        let (out, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let writer = tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                if sink.send(m).await.is_err() {
                    break;
                }
            }
        });
        let send = |v: Value| {
            let _ = out.send(Message::Text(v.to_string().into()));
        };

        let feed = self.code.attach_client(&sid);
        let mut forward = None;
        match feed {
            None => send(json!({"type": "exit", "code": null, "reason": "not running"})),
            Some(f) => {
                send(json!({"type": "state", "state": f.state}));
                if let Some(g) = f.guard {
                    send(json!({"type": "guard", "guard": g}));
                }
                if !f.scrollback.is_empty() {
                    let _ = out.send(Message::Binary(f.scrollback.into()));
                }
                if let Some(s) = f.steps {
                    send(s);
                }
                let (mut output, mut events) = (f.output, f.events);
                let out2 = out.clone();
                forward = Some(tokio::spawn(async move {
                    use tokio::sync::broadcast::error::RecvError;
                    loop {
                        tokio::select! {
                            b = output.recv() => match b {
                                Ok(b) => { let _ = out2.send(Message::Binary(b.as_ref().clone().into())); }
                                Err(RecvError::Lagged(_)) => continue,
                                Err(RecvError::Closed) => break,
                            },
                            e = events.recv() => match e {
                                Ok(e) => { let _ = out2.send(Message::Text(e.to_string().into())); }
                                Err(RecvError::Lagged(_)) => continue,
                                Err(RecvError::Closed) => break,
                            },
                        }
                    }
                }));
            }
        }

        while let Some(Ok(frame)) = stream.next().await {
            let text = match frame {
                Message::Text(t) => t.to_string(),
                Message::Close(_) => break,
                _ => continue,
            };
            let Ok(msg) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let id = msg.get("id").cloned().unwrap_or(Value::Null);
            match msg.get("type").and_then(Value::as_str) {
                Some("input") => {
                    if let Some(d) = msg.get("data").and_then(Value::as_str) {
                        let data = d.as_bytes().to_vec();
                        let class = IntentMinter::classify(&data);
                        let input = self.mint(&sid, class, data, &client);
                        if let Err(e) = self.code.submit(input).await {
                            tracing::debug!(session = %sid, error = %e.detail, "terminal input not written");
                        }
                    }
                }
                Some("resize") => {
                    let n = |k| {
                        msg.get(k)
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            .min(u16::MAX as u64) as u16
                    };
                    self.code.resize(&sid, n("cols"), n("rows"));
                }
                Some("message") => {
                    let text = msg
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let input = self.mint(&sid, InputClass::Message, text.into_bytes(), &client);
                    match self.code.send_message(input).await {
                        Ok(()) => send(json!({"type": "done", "id": id})),
                        Err(e) => send(json!({"type": "refused", "id": id, "error": e.detail})),
                    }
                }
                Some("alarm") => {
                    let text = msg
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let minutes = msg.get("minutes").and_then(Value::as_f64).unwrap_or(0.0);
                    let recurring = msg
                        .get("recurring")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let raw_repeats = msg.get("repeats").or_else(|| msg.get("max_fires"));
                    let max_fires = match raw_repeats {
                        None | Some(Value::Null) => Ok(None),
                        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
                            Some(n) if n >= 1 => Ok(Some(n)),
                            _ => Err(jardin_core::ApiError::bad_request(
                                "Repeat count must be a whole number (at least 1)",
                            )),
                        },
                    };
                    match max_fires {
                        Err(e) => send(json!({"type": "refused", "id": id, "error": e.detail})),
                        Ok(max_fires) => {
                            let input =
                                self.mint(&sid, InputClass::AlarmSet, text.into_bytes(), &client);
                            match self
                                .code
                                .set_alarm(input, minutes * 60.0, recurring, max_fires)
                            {
                                Ok(a) => send(json!({"type": "done", "id": id, "alarm": a})),
                                Err(e) => {
                                    send(json!({"type": "refused", "id": id, "error": e.detail}))
                                }
                            }
                        }
                    }
                }
                Some("choose") => {
                    let label = msg
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let question = msg
                        .get("question")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let r = match msg.get("index").and_then(Value::as_u64) {
                        Some(index) => {
                            let input =
                                self.mint(&sid, InputClass::Choice, label.into_bytes(), &client);
                            self.code
                                .choose(input, index as usize, question.as_deref())
                                .await
                        }
                        None => Err(jardin_core::ApiError::bad_request("which option?")),
                    };
                    match r {
                        Ok(()) => send(json!({"type": "done", "id": id})),
                        Err(e) => send(json!({"type": "refused", "id": id, "error": e.detail})),
                    }
                }
                _ => {}
            }
        }
        if let Some(f) = forward {
            f.abort();
        }
        drop(out);
        let _ = writer.await;
        self.code.detach_client(&sid);
    }
}

#[cfg(test)]
mod tests {
    /// Nothing but this file (and the provenance crate, which defines it) makes inputs: the
    /// guarantee that every input to an agent comes from a person's frame here.
    #[test]
    fn only_this_handler_mints() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut offenders = Vec::new();
        let mut stack = vec![root.join("crates")];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    if !p.ends_with("target") {
                        stack.push(p);
                    }
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    let rel = p
                        .strip_prefix(&root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    // Tests (in a crate's tests/ folder) make inputs as a person would; the code that runs
                    // in the server may not.
                    let allowed = rel.starts_with("crates/provenance/")
                        || rel.contains("/tests/")
                        || rel == "crates/server/src/term_ws.rs"
                        || rel == "crates/server/src/main.rs";
                    if !allowed && (text.contains("IntentMinter") || text.contains(".mint(")) {
                        offenders.push(rel);
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "only the terminal WebSocket may make inputs, but these files mention the minter: {offenders:?}"
        );
    }
}
