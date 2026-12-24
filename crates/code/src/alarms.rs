//! Alarms: a message of yours a running session's agent gets at the times you chose, every N
//! minutes or once, behind a preamble saying it's an automatic alarm and when you set it.
//!
//! Setting one is your input like any other (the terminal WebSocket makes it from your frame,
//! [`InputClass::AlarmSet`]), recorded in the session's input ledger with its exact text and
//! schedule. This module keeps only *when* to fire (`code_alarms`), never *what*: at each due
//! time it reads the alarm back from its ledger line ([`Ledger::alarm_grant`]: the line's hash
//! as it was written, and the chain intact past it), and the session writes that grant's firing
//! and records it ([`InputClass::Alarm`]).
//!
//! They fire only while the session runs. A time that comes while it's stopped is skipped
//! (a one-time alarm is then missed). An alarm fires even while the agent works, as typing would;
//! but not while agy shows a question (a choice, trust, a sign-in): an Enter there would answer
//! it, so that time is skipped, and said so.

use std::sync::Arc;

use jardin_core::{ApiError, ApiResult};
use jardin_provenance::{HumanInput, InputClass, Ledger};
use jardin_store::{Db, params};
use serde_json::{Value, json};

use crate::term::{Term, Written};
use crate::{Code, bad, termstate};

/// The longest an alarm waits (and repeats): a week.
pub const MAX_EVERY: f64 = 7.0 * 24.0 * 3600.0;
/// The longest message an alarm types.
pub const MAX_TEXT: usize = 20_000;
/// The most times a bounded alarm may repeat.
pub const MAX_FIRES: u32 = 10_000;

/// A row of `code_alarms`.
#[derive(Debug, Clone)]
pub struct AlarmRow {
    pub id: String,
    pub session: String,
    /// For showing; what's typed is read from the ledger line `set_seq`.
    pub text: String,
    pub every: f64,
    pub recurring: bool,
    /// Total number of firings when bounded (`None` means unlimited if `recurring`, or once if not).
    pub max_fires: Option<u32>,
    pub created: f64,
    pub next_at: Option<f64>,
    pub set_seq: u64,
    pub line_hash: String,
    /// on, off (you turned it off), done (fired its last time), missed (once, and its time was
    /// skipped), refused (its ledger line didn't check out).
    pub state: String,
    pub fired: i64,
    pub last_at: Option<f64>,
    pub note: Option<String>,
}

impl AlarmRow {
    fn from_json(r: &serde_json::Map<String, Value>) -> Self {
        let s = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
        let f = |k: &str| r.get(k).and_then(Value::as_f64);
        let i = |k: &str| r.get(k).and_then(Value::as_i64);
        Self {
            id: s("id").unwrap_or_default(),
            session: s("session").unwrap_or_default(),
            text: s("text").unwrap_or_default(),
            every: f("every").unwrap_or(0.0),
            recurring: i("recurring").unwrap_or(0) != 0,
            max_fires: i("max_fires").and_then(|v| u32::try_from(v).ok()),
            created: f("created").unwrap_or(0.0),
            next_at: f("next_at"),
            set_seq: i("set_seq").unwrap_or(0) as u64,
            line_hash: s("line_hash").unwrap_or_default(),
            state: s("state").unwrap_or_else(|| "off".into()),
            fired: i("fired").unwrap_or(0),
            last_at: f("last_at"),
            note: s("note"),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "text": self.text, "every": self.every, "recurring": self.recurring,
            "max_fires": self.max_fires,
            "created": self.created, "next_at": if self.state == "on" { self.next_at } else { None },
            "state": self.state, "fired": self.fired, "last_at": self.last_at, "note": self.note,
        })
    }
}

pub fn list(db: &Db, sid: &str) -> anyhow::Result<Vec<AlarmRow>> {
    Ok(db
        .q(
            "select * from code_alarms where session=? order by created",
            [sid],
        )?
        .iter()
        .map(AlarmRow::from_json)
        .collect())
}

fn due(db: &Db, sid: &str, now: f64) -> anyhow::Result<Vec<AlarmRow>> {
    Ok(db
        .q(
            "select * from code_alarms where session=? and state='on' and next_at <= ? order by next_at",
            params![sid, now],
        )?
        .iter()
        .map(AlarmRow::from_json)
        .collect())
}

/// What a firing (or a skipped time) left, unless the alarm was turned off meanwhile: then it
/// stays off.
fn save(db: &Db, a: &AlarmRow) -> anyhow::Result<()> {
    db.exec(
        "update code_alarms set next_at=?, state=?, fired=?, last_at=?, note=? where id=? and state='on'",
        params![a.next_at, a.state, a.fired, a.last_at, a.note, a.id],
    )?;
    Ok(())
}

/// Whether it's still on (you may have turned it off a moment ago).
fn still_on(db: &Db, id: &str) -> bool {
    db.q1("select state from code_alarms where id=?", [id])
        .ok()
        .flatten()
        .is_some_and(|r| r.get("state").and_then(Value::as_str) == Some("on"))
}

pub fn forget_session(db: &Db, sid: &str) -> anyhow::Result<()> {
    db.exec("delete from code_alarms where session=?", [sid])?;
    Ok(())
}

/// The first time after `now` on the alarm's beat (`from`, then every `every`).
fn next_after(from: f64, every: f64, now: f64) -> f64 {
    let mut t = from + every;
    if t <= now {
        t += ((now - t) / every).floor() * every + every;
    }
    t
}

fn clock(t: f64) -> String {
    chrono::DateTime::from_timestamp(t as i64, 0)
        .map(|d| d.format("%H:%M UTC").to_string())
        .unwrap_or_default()
}

impl Code {
    /// An alarm you set from the session's panel: `input` is its message (your frame, of kind
    /// [`InputClass::AlarmSet`]), `every` seconds from now and, when `recurring`, every `every`
    /// seconds after (up to `max_fires` total firings when given, else unlimited). The session has
    /// to be running: it's recorded in its input ledger.
    pub fn set_alarm(
        &self,
        input: HumanInput,
        every: f64,
        recurring: bool,
        max_fires: Option<u32>,
    ) -> ApiResult<Value> {
        if input.class() != InputClass::AlarmSet {
            return Err(ApiError::bad_request("not an alarm"));
        }
        let text = input.text();
        if text.trim().is_empty() {
            return Err(ApiError::bad_request("An alarm needs a message"));
        }
        if text.chars().count() > MAX_TEXT {
            return Err(ApiError::bad_request(format!(
                "An alarm's message can be {MAX_TEXT} characters at most"
            )));
        }
        let min = self.opts.alarm_min_every;
        if !(every.is_finite() && every >= min && every <= MAX_EVERY) {
            return Err(ApiError::bad_request(format!(
                "An alarm can be from {} minute{} to 7 days away",
                (min / 60.0).max(1.0 / 60.0),
                if (min - 60.0).abs() < 1e-9 { "" } else { "s" }
            )));
        }
        if let Some(n) = max_fires {
            if n == 0 || n > MAX_FIRES {
                return Err(ApiError::bad_request(format!(
                    "An alarm can repeat from 1 to {MAX_FIRES} times"
                )));
            }
        }
        // Normalize (recurring, max_fires) so 1 fire is always non-recurring and >=2 fires is recurring.
        let (recurring, max_fires) = match max_fires {
            Some(1) => (false, None),
            Some(n) => (true, Some(n)),
            None => (recurring, None),
        };
        let t = self
            .term(input.session())
            .filter(|t| t.running())
            .ok_or_else(|| ApiError::bad_request("An alarm can be set while the session runs"))?;
        let sid = t.sid.clone();
        let grant = t.set_alarm(input, every, recurring, max_fires).map_err(bad)?;
        let a = AlarmRow {
            id: jardin_core::ids::token_hex(4),
            session: sid.clone(),
            text: grant.spec().text.clone(),
            every,
            recurring,
            max_fires,
            created: grant.set_at(),
            next_at: Some(grant.set_at() + every),
            set_seq: grant.seq(),
            line_hash: grant.line_hash().to_string(),
            state: "on".into(),
            fired: 0,
            last_at: None,
            note: None,
        };
        self.db.exec(
            "insert into code_alarms(id, session, text, every, recurring, max_fires, created, next_at, set_seq, line_hash, state, fired)
             values(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'on', 0)",
            params![a.id, a.session, a.text, a.every, i64::from(a.recurring), a.max_fires.map(i64::from), a.created, a.next_at, a.set_seq as i64, a.line_hash],
        )?;
        tracing::info!(session = %sid, alarm = %a.id, every, recurring, ?max_fires, seq = a.set_seq, "alarm set");
        self.notify(&sid);
        Ok(a.to_json())
    }

    /// Turns an alarm off (it stays listed, as off).
    pub fn alarm_off(&self, sid: &str, id: &str) -> ApiResult<()> {
        let n = self.db.exec(
            "update code_alarms set state='off', next_at=null where session=? and id=? and state='on'",
            [sid, id],
        )?;
        if n == 0 && !list(&self.db, sid)?.iter().any(|a| a.id == id) {
            return Err(ApiError::not_found("No such alarm"));
        }
        self.notify(sid);
        Ok(())
    }

    pub fn alarms_json(&self, sid: &str) -> Value {
        Value::Array(
            list(&self.db, sid)
                .unwrap_or_default()
                .iter()
                .map(AlarmRow::to_json)
                .collect(),
        )
    }

    /// The session's due alarms, fired (each second, from the session's watch loop).
    pub(crate) async fn alarms_tick(self: &Arc<Self>, t: &Arc<Term>) {
        let now = jardin_core::time::now();
        let Ok(list) = due(&self.db, &t.sid, now) else {
            return;
        };
        let mut changed = false;
        for mut a in list {
            let at = a.next_at.unwrap_or(now);
            if at < t.started - 1.0 {
                skip(&mut a, now, "the session wasn't running then");
            } else {
                self.fire(t, &mut a, now).await;
            }
            if let Err(e) = save(&self.db, &a) {
                tracing::error!(alarm = %a.id, "couldn't save the alarm: {e:#}");
            }
            changed = true;
        }
        if changed {
            self.notify(&t.sid);
        }
    }

    async fn fire(&self, t: &Arc<Term>, a: &mut AlarmRow, now: f64) {
        let grant = match Ledger::alarm_grant(
            &t.folder.join("inputs.jsonl"),
            &t.sid,
            a.set_seq,
            &a.line_hash,
        ) {
            Ok(g) if g.session() == t.sid => g,
            Ok(_) => return refuse(a, "it belongs to another session"),
            Err(e) => {
                return refuse(
                    a,
                    &format!("its record in the input log doesn't check out: {e}"),
                );
            }
        };
        if t.agent == "agy" {
            let st = termstate::read(&t.lines());
            if matches!(
                st.state,
                termstate::State::Choice | termstate::State::Trust | termstate::State::Signin
            ) {
                return skip(
                    a,
                    now,
                    "agy was asking you something (an Enter would have answered it)",
                );
            }
        }
        if !still_on(&self.db, &a.id) {
            return;
        }
        let input = grant.fire();
        let bytes = match crate::message_bytes(t, input.text()) {
            Ok(b) => b,
            Err(e) => return skip(a, now, &e.detail),
        };
        match t.write_alarm(input, Written::Message(bytes)).await {
            Ok(()) => {
                a.fired += 1;
                a.last_at = Some(now);
                a.note = None;
                let done = !a.recurring || a.max_fires.is_some_and(|m| a.fired >= i64::from(m));
                if done {
                    a.state = "done".into();
                    a.next_at = None;
                } else {
                    a.next_at = Some(next_after(a.next_at.unwrap_or(now), a.every, now));
                }
                tracing::info!(session = %t.sid, alarm = %a.id, fired = a.fired, ?a.max_fires, "alarm fired");
                // Yours, as you set it: messages from connected sessions may wake it again.
                self.human_input(&t.sid);
            }
            Err(e) => skip(a, now, &format!("it couldn't be written: {e}")),
        }
    }
}

/// That time is skipped: a recurring alarm carries on at its next time, a one-time one is missed.
fn skip(a: &mut AlarmRow, now: f64, why: &str) {
    a.note = Some(format!(
        "Skipped at {}: {why}",
        clock(a.next_at.unwrap_or(now))
    ));
    if a.recurring {
        a.next_at = Some(next_after(a.next_at.unwrap_or(now), a.every, now));
    } else {
        a.state = "missed".into();
        a.next_at = None;
    }
}

fn refuse(a: &mut AlarmRow, why: &str) {
    tracing::warn!(alarm = %a.id, "alarm refused: {why}");
    a.state = "refused".into();
    a.next_at = None;
    a.note = Some(format!("Turned off: {why}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_time_keeps_the_beat() {
        assert_eq!(next_after(100.0, 60.0, 150.0), 160.0);
        assert_eq!(
            next_after(100.0, 60.0, 160.0),
            220.0,
            "not the time it's at"
        );
        assert_eq!(
            next_after(100.0, 60.0, 400.0),
            460.0,
            "times missed are skipped, on the beat"
        );
    }
}
