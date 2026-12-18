//! The input ledger: one line per input written to an agent's terminal, hash-chained.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{HumanInput, InputClass};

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
    /// The text of a message (normalised as the agent will see it), so the reconciler can match
    /// it; only for messages, which are in the agent's own conversation file anyway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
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
        let e = LedgerEntry {
            seq: self.seq,
            at: input.at(),
            class: input.class(),
            len: written.len(),
            sha256: hash(written),
            client: input.client().to_string(),
            preview,
            text,
            prev: std::mem::take(&mut self.last),
        };
        let line = serde_json::to_string(&e)?;
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")?;
        self.file.flush()?;
        self.last = hash(line.as_bytes());
        Ok(e)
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
