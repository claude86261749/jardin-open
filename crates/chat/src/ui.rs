//! What the chat side pushes to every open UI tab over `/ws/ui`, through
//! [`jardin_core::events::UiHub`].
//!
//! The messages are the Python server's: `message` (with the message as the API shows it),
//! `chat` and `chats` (sidebar summaries), `chat_deleted`, `chat_reload`, `batch`,
//! `batch_deleted`, `partial` (an answer as it streams, with its function calls so far),
//! `status` (the runner), `caps` (settings read from the sites), `runner` (Runner settings),
//! `skills`, `files`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jardin_core::events::UiHub;
use serde_json::{Value, json};

use crate::provider::Providers;
use crate::store::{Batch, ChatStore, Message, Status};

/// Answers as they are being written, by message id: what the UI shows before they are done.
#[derive(Default)]
pub struct Live {
    partials: Mutex<HashMap<String, String>>,
    partial_calls: Mutex<HashMap<String, Vec<Value>>>,
}

impl Live {
    pub fn set_text(&self, id: &str, text: &str) {
        self.partials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.into(), text.into());
    }
    pub fn text(&self, id: &str) -> Option<String> {
        self.partials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }
    pub fn set_calls(&self, id: &str, calls: Vec<Value>) {
        self.partial_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.into(), calls);
    }
    pub fn calls(&self, id: &str) -> Option<Vec<Value>> {
        self.partial_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }
    pub fn clear(&self, id: &str) {
        self.partials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.partial_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }
}

/// The chat side's pushes to the UI.
#[derive(Clone)]
pub struct Ui {
    hub: UiHub,
    store: ChatStore,
    live: Arc<Live>,
    providers: Providers,
}

impl Ui {
    pub fn new(hub: UiHub, store: ChatStore, live: Arc<Live>, providers: Providers) -> Self {
        Self {
            hub,
            store,
            live,
            providers,
        }
    }

    pub fn send(&self, msg: Value) {
        self.hub.send(msg);
    }

    /// A message as the API shows it: its files, the files it wrote (`outputs`), and while it
    /// runs, what it has written so far.
    pub fn public_message(&self, m: &Message) -> Value {
        let mut v = serde_json::to_value(m).unwrap_or(json!({}));
        v["files"] =
            serde_json::to_value(self.store.public_files(&m.attachments).unwrap_or_default())
                .unwrap_or(json!([]));
        let outputs = m.output_files();
        if !outputs.is_empty() {
            v["outputs"] =
                serde_json::to_value(self.store.public_files(&outputs).unwrap_or_default())
                    .unwrap_or(json!([]));
        }
        if m.status == Status::Running {
            if let Some(t) = self.live.text(&m.id) {
                v["partial"] = Value::String(t);
            }
            if let Some(c) = self.live.calls(&m.id) {
                v["partial_calls"] = Value::Array(c);
            }
        }
        v
    }

    pub fn batch_summary(&self, b: &Batch) -> Value {
        json!({"id": b.id, "name": b.name, "title": b.title, "created": b.created, "warnings": b.warnings,
               "counts": self.store.batch_counts(&b.id).unwrap_or_default()})
    }

    /// Per site: its label, the settings read from it, and the defaults for new chats there.
    pub fn providers_info(&self) -> Value {
        let mut out = serde_json::Map::new();
        for p in self.providers.all() {
            out.insert(
                p.id().into(),
                json!({"label": p.label(), "capabilities": self.store.kv(&p.caps_key()),
                       "defaults": self.store.kv(&p.defaults_key())}),
            );
        }
        Value::Object(out)
    }

    /// A message changed: it, and its chat's summary.
    pub fn message(&self, m: Option<&Message>) {
        let Some(m) = m else { return };
        self.send(json!({"type": "message", "message": self.public_message(m)}));
        self.chat(&m.chat_id);
    }

    /// A chat's summary changed (and its batch's counts with it).
    pub fn chat(&self, id: &str) {
        let Ok(summary) = self.store.chat_summaries(Some(&[id.to_string()])) else {
            return;
        };
        if let Some(s) = summary.first() {
            self.send(json!({"type": "chat", "chat": s}));
            if let Some(b) = &s.batch_id {
                self.batch(b);
            }
        }
    }

    pub fn chats(&self) {
        self.send(
            json!({"type": "chats", "chats": self.store.chat_summaries(None).unwrap_or_default()}),
        );
    }

    pub fn batch(&self, id: &str) {
        if let Ok(Some(b)) = self.store.batch(id) {
            self.send(json!({"type": "batch", "batch": self.batch_summary(&b)}));
        }
    }

    pub fn partial(&self, id: &str, text: &str, calls: &[Value]) {
        self.send(json!({"type": "partial", "id": id, "text": text, "calls": calls}));
    }

    pub fn status(&self, status: Value) {
        self.send(json!({"type": "status", "status": status}));
    }

    pub fn caps(&self) {
        let first = self.providers.default_provider();
        self.send(json!({"type": "caps", "capabilities": self.store.kv(&first.caps_key()),
                         "defaults": self.store.kv(&first.defaults_key()), "providers": self.providers_info()}));
    }
}
