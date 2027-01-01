//! Checking what an agent received against what people sent.

use serde::Serialize;

use crate::{InputClass, LedgerEntry};

/// An input the agent itself recorded (agy's log, pi's session file).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Received {
    pub at: f64,
    pub text: String,
}

/// How long after a person's input the agent may record it (its own clock, buffering).
const SLACK: f64 = 5.0;

/// Text as compared: control characters gone, runs of whitespace one space, trimmed.
pub fn normalise(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The inputs an agent received (at or after `since`, when this ledger started) that no person
/// sent: neither a message with the same text, nor typing or pasting in the terminal since the
/// agent's previous input. Both lists in time order.
pub fn reconcile(ledger: &[LedgerEntry], received: &[Received], since: f64) -> Vec<Received> {
    let mut out = Vec::new();
    let mut used = vec![false; ledger.len()];
    let mut prev_at = since - SLACK;
    for r in received.iter().filter(|r| r.at + SLACK >= since) {
        let text = normalise(&r.text);
        let window = |e: &LedgerEntry| e.at > prev_at - SLACK && e.at <= r.at + SLACK;
        // A message (or an alarm's firing, or a peer message) with this text, not matched before.
        let by_message = ledger.iter().enumerate().find(|(i, e)| {
            !used[*i]
                && matches!(
                    e.class,
                    InputClass::Message | InputClass::Alarm | InputClass::Peer
                )
                && e.text.as_deref() == Some(text.as_str())
                && e.at <= r.at + SLACK
        });
        let ok = if let Some((i, _)) = by_message {
            used[i] = true;
            true
        } else {
            // Typed or pasted in the terminal (agy edits the line, so the bytes aren't the text).
            ledger
                .iter()
                .any(|e| matches!(e.class, InputClass::Keys | InputClass::Paste) && window(e))
        };
        if !ok {
            out.push(r.clone());
        }
        prev_at = r.at;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seq: u64, at: f64, class: InputClass, text: Option<&str>) -> LedgerEntry {
        LedgerEntry {
            seq,
            at,
            class,
            len: 1,
            sha256: String::new(),
            client: "c".into(),
            preview: String::new(),
            text: text.map(normalise),
            alarm: None,
            alarm_of: None,
            prev: String::new(),
        }
    }

    fn got(at: f64, text: &str) -> Received {
        Received {
            at,
            text: text.into(),
        }
    }

    #[test]
    fn messages_and_typing_match() {
        let ledger = [
            entry(1, 100.0, InputClass::Message, Some("fix the tests")),
            entry(2, 200.0, InputClass::Keys, None),
            entry(3, 300.0, InputClass::Message, Some("again")),
        ];
        let received = [
            got(100.5, "fix  the tests"),
            got(201.0, "whatever was typed"),
            got(300.2, "again"),
        ];
        assert!(reconcile(&ledger, &received, 0.0).is_empty());
    }

    #[test]
    fn an_input_nobody_sent_shows() {
        let ledger = [entry(1, 100.0, InputClass::Message, Some("start"))];
        let received = [got(100.5, "start"), got(500.0, "continue on your own")];
        assert_eq!(
            reconcile(&ledger, &received, 0.0),
            vec![got(500.0, "continue on your own")]
        );
    }

    #[test]
    fn a_message_matches_once() {
        let ledger = [entry(1, 100.0, InputClass::Message, Some("go"))];
        let received = [got(100.5, "go"), got(160.0, "go")];
        assert_eq!(reconcile(&ledger, &received, 0.0), vec![got(160.0, "go")]);
    }

    #[test]
    fn an_alarm_firing_matches_like_a_message() {
        let ledger = [
            entry(1, 100.0, InputClass::AlarmSet, None),
            entry(
                2,
                700.0,
                InputClass::Alarm,
                Some("[Automatic alarm …] check"),
            ),
        ];
        assert!(reconcile(&ledger, &[got(700.5, "[Automatic alarm …] check")], 0.0).is_empty());
        // Setting it typed nothing: the agent receiving anything then is nobody's.
        assert_eq!(
            reconcile(&ledger[..1], &[got(100.5, "check")], 0.0).len(),
            1
        );
    }

    #[test]
    fn a_reply_isnt_typing() {
        let ledger = [entry(1, 100.0, InputClass::Reply, None)];
        assert_eq!(reconcile(&ledger, &[got(100.5, "hello")], 0.0).len(), 1);
    }

    #[test]
    fn inputs_from_before_the_ledger_are_not_judged() {
        let received = [got(50.0, "from an earlier session"), got(150.0, "new")];
        let ledger = [entry(1, 149.0, InputClass::Keys, None)];
        assert!(reconcile(&ledger, &received, 120.0).is_empty());
    }
}
