//! Answers taken cut off. A site may still be drawing an answer when its Run button says the
//! run is over; such an answer is read again from the page 15 s later (if the tab is still
//! free) or before the chat's next message, and stored whole when the page has more of it.

use std::sync::Arc;

use serde_json::Value;

use super::Runner;
use super::outputs::{merge_outputs, save_outputs};
use super::pool::{SlotRef, lk};
use crate::store::{MessagePatch, Status};

fn norm(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Runner {
    /// Reads the tab's last answer again and stores the whole of it when the page now has more.
    pub(crate) async fn repair(&self, s: &SlotRef, mid: &str) {
        let Ok(Some(m)) = self.store.message(mid) else {
            return;
        };
        let (run_before, page_id) = {
            let g = lk(s);
            if m.status != Status::Done || g.last_msg.as_deref() != Some(mid) {
                return;
            }
            (g.run_before, g.page_id.clone())
        };
        let Ok(p) = self.poll(s, run_before, 10.0).await else {
            return;
        };
        if p.get("pageId").and_then(Value::as_str) != page_id.as_deref()
            || jardin_core::json::truthy(p.get("running"))
        {
            return;
        }
        let new = p
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let old = m.text.trim();
        if new.chars().count() <= old.chars().count() || !norm(&new).starts_with(&norm(old)) {
            return;
        }
        let mut meta = m.meta.clone();
        let plain = p
            .get("plain")
            .and_then(Value::as_str)
            .filter(|x| !x.is_empty())
            .unwrap_or(&new)
            .to_string();
        meta.insert("plain".into(), Value::String(plain));
        meta.insert("repaired".into(), Value::Bool(true));
        if let Ok(Some(chat)) = self.store.chat(&m.chat_id) {
            if chat.batch_id.is_none() {
                // Merged, not replaced: the answer's images and earlier files stay with it.
                let saved = save_outputs(&self.store, &new, &self.config());
                let files = merge_outputs(&self.store, &m.output_files(), &saved);
                meta.insert(
                    "files".into(),
                    serde_json::to_value(files).unwrap_or(Value::Array(vec![])),
                );
            }
        }
        tracing::warn!(
            "message {mid} was stored cut off ({} of {} characters); stored the whole answer now",
            old.chars().count(),
            new.chars().count()
        );
        match self
            .store
            .message_update(mid, MessagePatch::default().text(new).meta(meta))
        {
            Ok(m) => self.ui.message(m.as_ref()),
            Err(e) => tracing::error!("couldn't store the repaired answer {mid}: {e:#}"),
        }
    }

    /// [`Runner::repair`], `delay` seconds after the answer was taken, if the tab is still free.
    pub(crate) fn repair_later(self: &Arc<Self>, s: SlotRef, mid: String, delay: f64) {
        let me = self.clone();
        self.tasks.spawn(format!("repair_later {mid}"), async move {
            me.sleep(delay).await;
            let still = |me: &Runner| {
                me.pool.contains(&s)
                    && !lk(&s).dirty
                    && lk(&s).last_msg.as_deref() == Some(mid.as_str())
            };
            if !still(&me) {
                return Ok(());
            }
            let Ok(_busy) = me.busy.try_lock() else {
                return Ok(());
            };
            if still(&me) {
                me.repair(&s, &mid).await;
            }
            Ok(())
        });
    }
}
