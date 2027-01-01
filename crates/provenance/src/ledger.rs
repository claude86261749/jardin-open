//! The input ledger: one line per input written to an agent's terminal, hash-chained.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AlarmGrant, AlarmInput, HumanInput, InputClass, PeerInput};

/// An alarm as its person set it: the message, how many seconds after it's set (and between
/// firings, when it repeats), and optionally how many times in total it may fire.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AlarmSpec {
    pub text: String,
    pub every: f64,
    pub recurring: bool,
    /// Total number of firings when bounded (`None` means unlimited if `recurring`, or once if not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fires: Option<u32>,
}

/// A line of the ledger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LedgerEntry {
    pub seq: u64,
    pub at: f64,
    pub class: InputClass,
    /// How many bytes went to the terminal.
    pub len: usize,
    /// SHA-256 of those bytes, hex.
    pub sha256: String,
    pub client: String,
    /// The start of a message's text or a choice's label; empty for keys, pastes and replies,
    /// which may hold a password typed into the terminal.
    pub preview: String,
    /// The text of a message or an alarm's firing (normalised as the agent will see it), so the
    /// reconciler can match it; only for those, which are in the agent's own conversation file
    /// anyway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// An alarm being set: its message, exactly, and its schedule. What its firings may type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alarm: Option<AlarmSpec>,
    /// An alarm's firing: the `seq` of the line that set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alarm_of: Option<u64>,
    /// SHA-256 of the previous line, hex ("" for the first).
    pub prev: String,
}

/// A session's ledger file (`inputs.jsonl` in the session folder).
pub struct Ledger {
    path: PathBuf,
    file: File,
    seq: u64,
    last: String,
}

const PREVIEW: usize = 120;

impl Ledger {
    /// Opens the ledger, checking the chain of what's already there. A broken chain is
    /// reported (logged and returned by [`Ledger::verify`]) but doesn't stop new lines.
    pub fn open(path: &Path) -> Result<Self> {
        let (seq, last) = match File::open(path) {
            Ok(f) => {
                let mut seq = 0;
                let mut last = String::new();
                for line in BufReader::new(f).lines() {
                    let line = line?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    if let Ok(e) = serde_json::from_str::<LedgerEntry>(&line) {
                        seq = e.seq;
                    }
                    last = hash(line.as_bytes());
                }
                (seq, last)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (0, String::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
            seq,
            last,
        })
    }

    /// Records `input`, for which `written` went to the terminal. Called by the session right
    /// after the write, with the bytes it actually wrote.
    pub fn record(&mut self, input: &HumanInput, written: &[u8]) -> Result<LedgerEntry> {
        self.seq += 1;
        let (preview, text) = match input.class() {
            InputClass::Message => {
                let t = input.text();
                (
                    t.chars().take(PREVIEW).collect(),
                    Some(crate::reconcile::normalise(&t)),
                )
            }
            InputClass::Choice => (input.text().chars().take(PREVIEW).collect(), None),
            _ => (String::new(), None),
        };
        if input.class() == InputClass::AlarmSet {
            anyhow::bail!("an alarm is set with set_alarm");
        }
        let e = LedgerEntry {
            seq: self.seq,
            at: input.at(),
            class: input.class(),
            len: written.len(),
            sha256: hash(written),
            client: input.client().to_string(),
            preview,
            text,
            alarm: None,
            alarm_of: None,
            prev: String::new(),
        };
        self.append(e)
    }

    /// Records a person setting an alarm (nothing goes to the terminal) and gives its grant.
    pub fn set_alarm(
        &mut self,
        input: HumanInput,
        every: f64,
        recurring: bool,
        max_fires: Option<u32>,
    ) -> Result<(LedgerEntry, AlarmGrant)> {
        if input.class() != InputClass::AlarmSet {
            anyhow::bail!("not an alarm being set");
        }
        if !(every.is_finite() && every > 0.0) {
            anyhow::bail!("an alarm needs a time");
        }
        if max_fires == Some(0) {
            anyhow::bail!("an alarm's repeat count must be at least 1");
        }
        let spec = AlarmSpec {
            text: input.text(),
            every,
            recurring,
            max_fires,
        };
        self.seq += 1;
        let e = LedgerEntry {
            seq: self.seq,
            at: input.at(),
            class: InputClass::AlarmSet,
            len: 0,
            sha256: hash(b""),
            client: input.client().to_string(),
            preview: spec.text.chars().take(PREVIEW).collect(),
            text: None,
            alarm: Some(spec.clone()),
            alarm_of: None,
            prev: String::new(),
        };
        let e = self.append(e)?;
        let grant = AlarmGrant {
            session: input.session().to_string(),
            seq: e.seq,
            spec,
            set_at: e.at,
            line: self.last.clone(),
        };
        Ok((e, grant))
    }

    /// Records an alarm's firing, for which `written` went to the terminal.
    pub fn record_alarm(&mut self, input: &AlarmInput, written: &[u8]) -> Result<LedgerEntry> {
        self.seq += 1;
        let e = LedgerEntry {
            seq: self.seq,
            at: input.at(),
            class: InputClass::Alarm,
            len: written.len(),
            sha256: hash(written),
            client: format!("alarm:{}", input.of()),
            preview: input.text().chars().take(PREVIEW).collect(),
            text: Some(crate::reconcile::normalise(input.text())),
            alarm: None,
            alarm_of: Some(input.of()),
            prev: String::new(),
        };
        self.append(e)
    }

    /// Records a message delivered from a connected peer session to the terminal.
    pub fn record_peer(&mut self, input: &PeerInput, written: &[u8]) -> Result<LedgerEntry> {
        self.seq += 1;
        let e = LedgerEntry {
            seq: self.seq,
            at: input.at(),
            class: InputClass::Peer,
            len: written.len(),
            sha256: hash(written),
            client: format!("peer:{}:{}", input.from(), input.message_id()),
            preview: input.text().chars().take(PREVIEW).collect(),
            text: Some(crate::reconcile::normalise(input.text())),
            alarm: None,
            alarm_of: None,
            prev: String::new(),
        };
        self.append(e)
    }

    fn append(&mut self, mut e: LedgerEntry) -> Result<LedgerEntry> {
        e.prev = std::mem::take(&mut self.last);
        let line = serde_json::to_string(&e)?;
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")?;
        self.file.flush()?;
        self.last = hash(line.as_bytes());
        Ok(e)
    }

    /// The grant of the alarm set at line `seq` of the ledger at `path`, read back from that
    /// line: refused when there's no such line, it isn't an alarm being set, its hash isn't
    /// `line_hash` (what [`AlarmGrant::line_hash`] said when it was set), or the chain is broken
    /// up to the line after it (where a change to it would show).
    pub fn alarm_grant(
        path: &Path,
        session: &str,
        seq: u64,
        line_hash: &str,
    ) -> Result<AlarmGrant> {
        if let Some(broken) = Self::verify(path)? {
            if broken <= seq + 1 {
                anyhow::bail!("the input log was changed at line {broken}, by this alarm's");
            }
        }
        let f = File::open(path).with_context(|| format!("reading {}", path.display()))?;
        for line in BufReader::new(f).lines() {
            let line = line?;
            let Ok(e) = serde_json::from_str::<LedgerEntry>(&line) else {
                continue;
            };
            if e.seq != seq {
                continue;
            }
            if hash(line.as_bytes()) != line_hash {
                anyhow::bail!("line {seq} of the input log isn't as it was written");
            }
            return match (e.class, e.alarm) {
                (InputClass::AlarmSet, Some(spec)) => Ok(AlarmGrant {
                    session: session.to_string(),
                    seq,
                    spec,
                    set_at: e.at,
                    line: line_hash.to_string(),
                }),
                _ => anyhow::bail!("line {seq} of the input log isn't an alarm being set"),
            };
        }
        anyhow::bail!("the input log has no line {seq}")
    }

    /// The newest `limit` entries, oldest first.
    pub fn tail(&self, limit: usize) -> Result<Vec<LedgerEntry>> {
        read(&self.path, limit)
    }

    /// Checks the whole chain: None when intact, else the seq of the first line that doesn't
    /// follow from the one before it.
    pub fn verify(path: &Path) -> Result<Option<u64>> {
        let f = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut prev = String::new();
        for (i, line) in BufReader::new(f).lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let e: LedgerEntry = match serde_json::from_str(&line) {
                Ok(e) => e,
                Err(_) => return Ok(Some(i as u64 + 1)),
            };
            if e.prev != prev {
                return Ok(Some(e.seq));
            }
            prev = hash(line.as_bytes());
        }
        Ok(None)
    }
}

/// The newest `limit` entries of a ledger file, oldest first (empty when there's no file).
pub fn read(path: &Path, limit: usize) -> Result<Vec<LedgerEntry>> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out: std::collections::VecDeque<LedgerEntry> = std::collections::VecDeque::new();
    for line in BufReader::new(f).lines() {
        if let Ok(e) = serde_json::from_str::<LedgerEntry>(&line?) {
            out.push_back(e);
            if out.len() > limit {
                out.pop_front();
            }
        }
    }
    Ok(out.into())
}

fn hash(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IntentMinter;

    fn minter() -> IntentMinter {
        // Tests in this crate may make their own (the process-wide one is for the server).
        IntentMinter { _private: () }
    }

    #[test]
    fn records_and_chains() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("inputs.jsonl");
        let m = minter();
        let mut l = Ledger::open(&p).unwrap();
        let a = l
            .record(
                &m.mint("s", InputClass::Keys, b"secret\r".to_vec(), "c1"),
                b"secret\r",
            )
            .unwrap();
        let b = l
            .record(
                &m.mint("s", InputClass::Message, b"fix the  tests\n".to_vec(), "c1"),
                b"\x1b[200~fix\x1b[201~\r",
            )
            .unwrap();
        assert_eq!((a.seq, b.seq), (1, 2));
        assert_eq!(a.preview, "", "keys are never previewed");
        assert_eq!(b.preview, "fix the  tests\n");
        assert_eq!(b.text.as_deref(), Some("fix the tests"));
        assert_eq!(Ledger::verify(&p).unwrap(), None);
        // Reopening carries on the chain.
        drop(l);
        let mut l = Ledger::open(&p).unwrap();
        let c = l
            .record(
                &m.mint("s", InputClass::Choice, b"Yes".to_vec(), "c2"),
                b"\x1b[B\r",
            )
            .unwrap();
        assert_eq!(c.seq, 3);
        assert_eq!(Ledger::verify(&p).unwrap(), None);
        assert_eq!(
            l.tail(2).unwrap().iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![2, 3]
        );
    }

    #[test]
    fn an_alarm_is_set_read_back_and_fired() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("inputs.jsonl");
        let m = minter();
        let mut l = Ledger::open(&p).unwrap();
        l.record(
            &m.mint("s", InputClass::Message, b"hi".to_vec(), "c"),
            b"hi",
        )
        .unwrap();
        let (e, grant) = l
            .set_alarm(
                m.mint("s", InputClass::AlarmSet, b"check the  build".to_vec(), "c"),
                600.0,
                true,
                None,
            )
            .unwrap();
        assert_eq!((e.seq, e.class, e.len), (2, InputClass::AlarmSet, 0));
        assert_eq!(
            e.alarm.as_ref().unwrap().text,
            "check the  build",
            "kept exactly"
        );
        let fire = grant.fire();
        assert!(
            fire.text()
                .starts_with("[Automatic alarm from Jardin, set by the user on ")
        );
        assert!(
            fire.text()
                .contains("repeats every 10 minutes; not typed just now] check the  build")
        );
        let f = l.record_alarm(&fire, fire.text().as_bytes()).unwrap();
        assert_eq!(
            (f.class, f.alarm_of, f.client.as_str()),
            (InputClass::Alarm, Some(2), "alarm:2")
        );
        assert_eq!(Ledger::verify(&p).unwrap(), None);
        // Read back from its line, the same grant.
        let h = grant.line_hash().to_string();
        let back = Ledger::alarm_grant(&p, "s", 2, &h).unwrap();
        assert_eq!(
            (back.seq(), back.spec(), back.set_at()),
            (2, grant.spec(), grant.set_at())
        );
        assert!(
            Ledger::alarm_grant(&p, "s", 1, &h).is_err(),
            "a message isn't an alarm"
        );
        assert!(Ledger::alarm_grant(&p, "s", 9, &h).is_err(), "no such line");
        assert!(
            Ledger::alarm_grant(&p, "s", 2, "0").is_err(),
            "another hash"
        );
        // Its text changed in the file: refused.
        let text = std::fs::read_to_string(&p)
            .unwrap()
            .replace("check the  build", "rm -rf ~");
        std::fs::write(&p, &text).unwrap();
        assert!(Ledger::alarm_grant(&p, "s", 2, &h).is_err());
        // Even as the last line, where the chain can't show it: its hash does.
        let first_two: Vec<&str> = text.lines().take(2).collect();
        std::fs::write(&p, format!("{}\n", first_two.join("\n"))).unwrap();
        assert_eq!(Ledger::verify(&p).unwrap(), None, "the chain can't tell");
        assert!(Ledger::alarm_grant(&p, "s", 2, &h).is_err());
    }

    #[test]
    fn a_once_alarm_says_so_and_set_needs_its_kind() {
        let dir = tempfile::tempdir().unwrap();
        let m = minter();
        let mut l = Ledger::open(&dir.path().join("inputs.jsonl")).unwrap();
        let (_, g) = l
            .set_alarm(
                m.mint("s", InputClass::AlarmSet, b"x".to_vec(), "c"),
                60.0,
                false,
                None,
            )
            .unwrap();
        assert!(
            g.preamble().contains("; once, 1 minute after it was set;"),
            "{}",
            g.preamble()
        );
        let (_, g3) = l
            .set_alarm(
                m.mint("s", InputClass::AlarmSet, b"three".to_vec(), "c"),
                300.0,
                true,
                Some(3),
            )
            .unwrap();
        assert!(
            g3.preamble().contains("; repeats every 5 minutes, 3 times;"),
            "{}",
            g3.preamble()
        );
        assert!(
            l.set_alarm(
                m.mint("s", InputClass::AlarmSet, b"zero".to_vec(), "c"),
                60.0,
                true,
                Some(0),
            )
            .is_err()
        );
        assert!(
            l.set_alarm(
                m.mint("s", InputClass::Message, b"x".to_vec(), "c"),
                60.0,
                false,
                None,
            )
            .is_err()
        );
        assert!(
            l.record(&m.mint("s", InputClass::AlarmSet, b"x".to_vec(), "c"), b"")
                .is_err()
        );
    }

    #[test]
    fn a_changed_line_shows() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("inputs.jsonl");
        let m = minter();
        let mut l = Ledger::open(&p).unwrap();
        for t in ["one", "two", "three"] {
            l.record(
                &m.mint("s", InputClass::Message, t.as_bytes().to_vec(), "c"),
                t.as_bytes(),
            )
            .unwrap();
        }
        let text = std::fs::read_to_string(&p)
            .unwrap()
            .replace("\"two\"", "\"TWO\"");
        std::fs::write(&p, text).unwrap();
        assert_eq!(
            Ledger::verify(&p).unwrap(),
            Some(3),
            "the line after the changed one no longer follows"
        );
        let text: Vec<String> = std::fs::read_to_string(&p)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        std::fs::write(&p, format!("{}\n{}\n", text[0], text[2])).unwrap();
        assert_eq!(
            Ledger::verify(&p).unwrap(),
            Some(3),
            "a removed line shows too"
        );
    }
}
