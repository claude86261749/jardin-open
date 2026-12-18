//! The page reader against answers saved from the live sites (`tests/fixtures`), ported from
//! the Python server's `tests/test_pages.py`: each fixture holds an answer's turns as the
//! extension sends them and what was read from them on the live page.
//!
//! Beyond those checks, the whole reading of every fixture, and of a set of odd snippets (in
//! `tests/golden`), must equal what the Python `pages.py` read from them, field for field: the
//! port must not drift from it.

use std::path::PathBuf;

use serde_json::{Value, json};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(path: PathBuf) -> Value {
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|s| s.as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Named checks, printed as they go, failing the test at the end (as the Python script did).
#[derive(Default)]
struct Checks {
    passed: usize,
    failed: Vec<String>,
}

impl Checks {
    fn check<T: PartialEq + std::fmt::Debug>(&mut self, name: &str, got: T, want: T) {
        if got == want {
            println!("PASS {name}");
            self.passed += 1;
        } else {
            println!("FAIL {name}\n  expected: {want:?}\n  got:      {got:?}");
            self.failed.push(name.to_string());
        }
    }

    fn done(self, what: &str) {
        println!(
            "{what}: {} passed, {} failed",
            self.passed,
            self.failed.len()
        );
        assert!(self.failed.is_empty(), "{what}: failed: {:?}", self.failed);
    }
}

/// A check of files_in: its name, the answer's text, and the files (name, content) it wrote.
type FileCase = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// The fixtures (agy-* are code sessions', read elsewhere), by name.
fn fixtures() -> Vec<(String, Value)> {
    let dir = root().join("tests/fixtures");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter(|p| {
            !p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .starts_with("agy-")
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|p| {
            (
                p.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                load(p),
            )
        })
        .collect()
}

#[test]
fn answers_saved_from_the_live_sites() {
    let mut c = Checks::default();
    for (name, fx) in fixtures() {
        let r = jardin_pages::read(
            fx["provider"].as_str().unwrap_or(""),
            &strings(&fx["turns"]),
        )
        .expect("reads");
        let want = &fx["expected"];
        if want.is_null() {
            // An answer turn AI Studio hadn't drawn: nothing to read, and it says so.
            c.check(
                &format!("{name}: no text from an undrawn turn"),
                r["text"].as_str(),
                Some(""),
            );
            c.check(
                &format!("{name}: undrawn turn noticed"),
                r["unrenderedTurns"].as_u64().unwrap_or(0) > 0,
                true,
            );
            continue;
        }
        if let Some(terms) = want.get("must_contain") {
            for term in strings(terms) {
                c.check(
                    &format!("{name}: keeps {term}"),
                    r["text"].as_str().unwrap_or("").contains(&term),
                    true,
                );
            }
            continue;
        }
        c.check(
            &format!("{name}: answer"),
            r["text"].as_str(),
            want["text"].as_str(),
        );
        if let Some(thoughts) = want.get("thoughts") {
            let has = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty());
            c.check(
                &format!("{name}: has reasoning"),
                has(&r["thoughts"]),
                has(thoughts),
            );
        }
        if let Some(calls) = want.get("calls") {
            let got: Vec<Value> = r["calls"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|c| json!({"name": c["name"], "args": c["args"]}))
                        .collect()
                })
                .unwrap_or_default();
            c.check(
                &format!("{name}: function calls"),
                Value::Array(got),
                calls.clone(),
            );
        }
        c.check(
            &format!("{name}: finished"),
            r["finished"].as_bool(),
            Some(true),
        );
        c.check(
            &format!("{name}: no error"),
            r["turnError"].clone(),
            Value::Null,
        );
    }

    // Files an answer writes: "File: `name`" and a fenced block. Names in backticks keep their
    // underscores; a longer or tilde fence holds code blocks of its own.
    let files: [FileCase; 8] = [
        (
            "backticked name",
            "File: `__init__.py`\n\n```python\nx = 1\n```",
            &[("__init__.py", "x = 1\n")],
        ),
        (
            "plain name",
            "File: data.csv\n```\na,b\n1,2\n```",
            &[("data.csv", "a,b\n1,2\n")],
        ),
        (
            "bold label",
            "**File:** `notes.txt`\n\n```\nhi\n```",
            &[("notes.txt", "hi\n")],
        ),
        (
            "tilde fence holding code blocks",
            "File: `README.md`\n~~~~markdown\n# T\n```bash\npip install .\n```\n~~~~",
            &[("README.md", "# T\n```bash\npip install .\n```\n")],
        ),
        (
            "longer fence holding code blocks",
            "File: `README.md`\n````markdown\n```py\nx\n```\n````",
            &[("README.md", "```py\nx\n```\n")],
        ),
        (
            "path kept, parents dropped",
            "File: `../../etc/src/app.py`\n```\np\n```",
            &[("etc/src/app.py", "p\n")],
        ),
        (
            "the last of a name wins",
            "File: `a.txt`\n```\n1\n```\n\nFile: `a.txt`\n```\n2\n```",
            &[("a.txt", "2\n")],
        ),
        (
            "a code block alone is no file",
            "Here:\n\n```python\nprint(1)\n```",
            &[],
        ),
    ];
    for (name, text, want) in files {
        let got: Vec<(String, String)> = jardin_pages::files_in(text)
            .into_iter()
            .map(|f| (f.name, f.content))
            .collect();
        let want: Vec<(String, String)> = want
            .iter()
            .map(|(n, c)| (n.to_string(), c.to_string()))
            .collect();
        c.check(&format!("files: {name}"), got, want);
    }
    c.done("test_pages");
}

#[test]
fn fixtures_read_as_the_python_server_read_them() {
    let golden = load(root().join("crates/pages/tests/golden/fixture-reads.json"));
    let mut c = Checks::default();
    for (name, fx) in fixtures() {
        let r = jardin_pages::read(
            fx["provider"].as_str().unwrap_or(""),
            &strings(&fx["turns"]),
        )
        .expect("reads");
        c.check(
            &format!("{name}: the whole reading"),
            r,
            golden[&name].clone(),
        );
    }
    c.done("fixture readings");
}

#[test]
fn odd_markup_reads_as_the_python_server_read_it() {
    let cases = load(root().join("crates/pages/tests/golden/edge-cases.json"));
    let mut c = Checks::default();
    for (i, case) in cases.as_array().expect("a list").iter().enumerate() {
        let provider = case["provider"].as_str().unwrap_or("");
        let r = jardin_pages::read(provider, &strings(&case["turns"])).expect("reads");
        c.check(
            &format!("case {i} ({provider})"),
            r,
            case["expected"].clone(),
        );
    }
    c.done("odd markup");
}

#[test]
fn texts_read_as_the_python_server_read_them() {
    let cases = load(root().join("crates/pages/tests/golden/text-cases.json"));
    let mut c = Checks::default();
    for (i, case) in cases["files"].as_array().expect("files").iter().enumerate() {
        let got = serde_json::to_value(jardin_pages::files_in(case["text"].as_str().unwrap_or("")))
            .expect("json");
        c.check(&format!("files {i}"), got, case["expected"].clone());
    }
    for (i, case) in cases["plain"].as_array().expect("plain").iter().enumerate() {
        let got = jardin_pages::plain_of(case["text"].as_str().unwrap_or(""));
        c.check(
            &format!("plain {i}"),
            Value::String(got),
            case["expected"].clone(),
        );
    }
    for (i, case) in cases["tokens"]
        .as_array()
        .expect("tokens")
        .iter()
        .enumerate()
    {
        let got = jardin_pages::token_usage(&strings(&case["texts"])).unwrap_or(Value::Null);
        c.check(&format!("tokens {i}"), got, case["expected"].clone());
    }
    c.done("texts");
}

#[test]
fn html_nested_too_deeply_is_an_error_not_a_crash() {
    // On a thread with a small stack, as a tokio worker has (2 MiB).
    let deep = format!(
        "<ms-chat-turn><ms-text-chunk>{}x</ms-text-chunk></ms-chat-turn>",
        "<span>".repeat(5000)
    );
    let r = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || jardin_pages::read("aistudio", &[deep]).map(|_| ()))
        .expect("thread")
        .join()
        .expect("no stack overflow");
    assert!(r.is_err(), "{r:?}");
    let fine = format!(
        "<ms-chat-turn><ms-text-chunk>{}x</ms-text-chunk></ms-chat-turn>",
        "<span>".repeat(250)
    );
    let r = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || jardin_pages::read("aistudio", &[fine]))
        .expect("thread")
        .join()
        .expect("no stack overflow")
        .expect("reads");
    assert_eq!(r["text"], "x");
}
