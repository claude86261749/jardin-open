//! What is sent: the turns still to answer, and when a chat isn't hot in its tab, its whole
//! history as one transcript message (a replay), with its files sent again.

use serde_json::{Value, json};

use crate::store::{ChatStore, Message, Role, Status};
use crate::util::py;

/// Leads a replayed transcript.
pub const REPLAY_HEADER: &str = "[This conversation was restored from a saved transcript. The earlier turns are below, in order. Treat them as our conversation so far and reply only to the last user turn. Functions you called earlier appear as <function_call> tags followed by their <function_response>; those calls are finished. Don't mention this note or the tags.]";

/// Sent in the same Temporary chat when the model stops after its function calls without
/// answering (seen on the real page, Dec 2026): the results are still there, so asking it to
/// go on is far cheaper than running every function again in a retry.
pub const NUDGE: &str = "Please go on: answer my last message using the function results above.";

/// A chat split at the message to answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The answered conversation: your messages and the answers that are done.
    pub history: Vec<Message>,
    /// Your messages after the last done answer: what this answer replies to.
    pub pending: Vec<Message>,
    /// The last done answer, if any.
    pub last_model: Option<String>,
}

/// Splits the chat before `msg` into the answered history and the turns still to answer.
pub fn plan(all: &[Message], msg: &Message) -> Plan {
    let prior: Vec<&Message> = all.iter().filter(|m| m.seq < msg.seq).collect();
    let last_done = prior
        .iter()
        .rposition(|m| m.role == Role::Model && m.status == Status::Done);
    let (answered, rest) = match last_done {
        Some(i) => (&prior[..=i], &prior[i + 1..]),
        None => (&prior[..0], &prior[..]),
    };
    Plan {
        history: answered
            .iter()
            .filter(|m| m.role == Role::User || m.status == Status::Done)
            .map(|m| (*m).clone())
            .collect(),
        pending: rest
            .iter()
            .filter(|m| m.role == Role::User)
            .map(|m| (*m).clone())
            .collect(),
        last_model: last_done.map(|i| prior[i].id.clone()),
    }
}

/// One answered function call, as it appears in a replayed transcript.
pub fn call_line(c: &Value) -> String {
    let name = c.get("name").map(py::py_str).unwrap_or_default();
    let args = match c.get("args") {
        Some(a) if jardin_core::json::truthy(Some(a)) => a.clone(),
        _ => json!({}),
    };
    let response = c.get("response").cloned().unwrap_or(Value::Null);
    format!(
        "<function_call name=\"{name}\">{}</function_call>\n<function_response name=\"{name}\">{}</function_response>",
        py::dumps(&args),
        py::dumps(&response)
    )
}

fn texts(pending: &[Message]) -> String {
    pending
        .iter()
        .filter(|m| !m.text.is_empty())
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Your messages to send as they are, in a chat that goes on in its tab.
pub fn continued(pending: &[Message]) -> (String, Vec<String>) {
    (
        texts(pending),
        pending.iter().flat_map(|m| m.attachments.clone()).collect(),
    )
}

/// The message for a new conversation: the pending turns, or the whole transcript when there is
/// history; `preamble` (a site's stand-in for system instructions) in front. Returns the text and
/// the files to attach.
pub fn compose(
    store: &ChatStore,
    plan: &Plan,
    reattach: bool,
    preamble: &str,
) -> (String, Vec<String>) {
    let (text, files) = transcript(store, &plan.history, &plan.pending, reattach);
    if preamble.trim().is_empty() {
        return (text, files);
    }
    (
        format!(
            "[Instructions for this whole conversation:\n{}\n]\n\n{text}",
            preamble.trim()
        ),
        files,
    )
}

fn transcript(
    store: &ChatStore,
    history: &[Message],
    pending: &[Message],
    reattach: bool,
) -> (String, Vec<String>) {
    let files_note = |m: &Message, sent: bool| -> String {
        if m.attachments.is_empty() {
            return String::new();
        }
        let names: Vec<String> = store
            .files(&m.attachments)
            .unwrap_or_default()
            .iter()
            .map(|f| {
                format!(
                    "{}{}",
                    f.name,
                    if f.forgotten.is_some_and(|t| t != 0.0) {
                        " (forgotten)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        let names = names.join(", ");
        if sent {
            format!("\n[Attached: {names}]")
        } else {
            format!("\n[Attached earlier, not re-sent: {names}]")
        }
    };
    if history.is_empty() {
        return continued(pending);
    }
    let mut parts = vec![REPLAY_HEADER.to_string()];
    let mut files = Vec::new();
    for m in history {
        let sent = m.role == Role::User && reattach;
        if sent {
            files.extend(m.attachments.iter().cloned());
        }
        let calls: String = if m.role == Role::Model {
            m.meta
                .get("calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|c| call_line(c) + "\n")
                .collect()
        } else {
            String::new()
        };
        parts.push(format!(
            "<turn role=\"{}\">\n{calls}{}{}\n</turn>",
            m.role.as_str(),
            m.text,
            files_note(m, sent)
        ));
    }
    let mut last = texts(pending);
    for m in pending {
        last.push_str(&files_note(m, true));
    }
    files.extend(pending.iter().flat_map(|m| m.attachments.clone()));
    parts.push(format!("<turn role=\"user\">\n{last}\n</turn>"));
    (parts.join("\n\n"), files)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::Map;

    use super::*;
    use crate::testing::FakeClock;

    fn setup() -> (ChatStore, String, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let s = ChatStore::new(
            jardin_store::Db::memory().unwrap(),
            dir.path(),
            Arc::new(FakeClock::at(1.0)),
        )
        .unwrap();
        let c = s.chat_create("c", &Map::new(), None, None, 0).unwrap();
        (s, c.id, dir)
    }

    #[test]
    fn plans_and_replays() {
        let (s, chat, _d) = setup();
        let f = s.file_add("a.txt", "text/plain", b"a", "upload").unwrap();
        let add = |role, text: &str, att: &[String], status| {
            s.message_add(&chat, role, text, att, status, &Map::new())
                .unwrap()
        };
        add(
            Role::User,
            "first",
            std::slice::from_ref(&f.id),
            Status::Sent,
        );
        let a1 = add(Role::Model, "answer one", &[], Status::Done);
        let mut meta = Map::new();
        meta.insert(
            "calls".into(),
            json!([{"name": "f", "args": {"x": 1}, "response": {"result": "é"}}]),
        );
        s.message_update(&a1.id, crate::store::MessagePatch::default().meta(meta))
            .unwrap();
        add(Role::User, "cancelled", &[], Status::Sent);
        add(Role::Model, "", &[], Status::Cancelled);
        add(Role::User, "second", &[], Status::Sent);
        let target = add(Role::Model, "", &[], Status::Queued);
        let all = s.messages(&chat).unwrap();
        let p = plan(&all, &target);
        assert_eq!(
            p.history
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["first", "answer one"]
        );
        assert_eq!(
            p.pending
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["cancelled", "second"]
        );
        assert_eq!(p.last_model.as_deref(), Some(a1.id.as_str()));
        let (text, files) = compose(&s, &p, true, "");
        assert_eq!(files, vec![f.id.clone()]);
        assert_eq!(
            text,
            format!(
                "{REPLAY_HEADER}\n\n<turn role=\"user\">\nfirst\n[Attached: a.txt]\n</turn>\n\n<turn role=\"model\">\n<function_call name=\"f\">{{\"x\": 1}}</function_call>\n<function_response name=\"f\">{{\"result\": \"é\"}}</function_response>\nanswer one\n</turn>\n\n<turn role=\"user\">\ncancelled\n\nsecond\n</turn>"
            )
        );
        let (text, files) = compose(&s, &p, false, " Be brief. ");
        assert!(files.is_empty());
        assert!(text.starts_with("[Instructions for this whole conversation:\nBe brief.\n]\n\n"));
        assert!(text.contains("first\n[Attached earlier, not re-sent: a.txt]"));
        // No history: just the pending turns.
        let first = plan(&all, &all[1]);
        assert_eq!(
            compose(&s, &first, true, ""),
            ("first".to_string(), vec![f.id.clone()])
        );
    }
}
