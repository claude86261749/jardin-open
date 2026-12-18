//! What the ported test scripts share: named checks that print as they go (as the Python
//! scripts did) and fail the test at the end, and the repository's fixtures.

#![allow(dead_code)] // each test file uses part of it

use std::path::PathBuf;

/// Named checks, printed as they go, failing the test at the end.
#[derive(Default)]
pub struct Checks {
    passed: usize,
    failed: Vec<String>,
}

impl Checks {
    /// A check that holds or not; `detail` is printed when it doesn't.
    pub fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Debug) {
        if ok {
            println!("PASS {name}");
            self.passed += 1;
        } else {
            println!("FAIL {name}: {detail:?}");
            self.failed.push(name.to_string());
        }
    }

    /// A check that two values are equal.
    pub fn equal<T: PartialEq + std::fmt::Debug>(&mut self, name: &str, got: T, want: T) {
        let ok = got == want;
        self.check(
            name,
            ok,
            format_args!("\n  expected: {want:?}\n  got:      {got:?}"),
        );
    }

    pub fn skip(&self, what: &str) {
        println!("SKIP {what}");
    }

    pub fn done(self, what: &str) {
        println!(
            "{what}: {} passed, {} failed",
            self.passed,
            self.failed.len()
        );
        assert!(self.failed.is_empty(), "{what}: failed: {:?}", self.failed);
    }
}

/// The repository's root.
pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A file of `tests/fixtures`.
pub fn fixture(name: &str) -> PathBuf {
    root().join("tests/fixtures").join(name)
}

/// A golden file of this crate's tests (what the Python server read from the same input).
pub fn golden(name: &str) -> serde_json::Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// JSON without its null fields (for comparing values where "absent" and "null" mean the same).
pub fn without_nulls(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(_, x)| !x.is_null())
                .map(|(k, x)| (k.clone(), without_nulls(x)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(without_nulls).collect()),
        other => other.clone(),
    }
}
