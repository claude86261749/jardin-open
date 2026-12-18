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

/// An AI Studio answer turn as the probe found it (Dec 2026), with its action strip: `strip`
/// goes inside `div.turn-action-strip`.
fn strip_turn(text: &str, strip: &str) -> String {
    format!(
        r#"<ms-chat-turn class="text-chunk-host agent-turn"><div class="chat-turn-container code-block-aligner model render"><div class="virtual-scroll-container model-prompt-container" data-turn-role="Model"><div class="turn-content"><ms-prompt-chunk class="text-chunk"><ms-text-chunk><ms-cmark-node>{text}</ms-cmark-node></ms-text-chunk></ms-prompt-chunk><div class="turn-information"></div></div></div><div role="toolbar" class="turn-action-strip pinned" aria-label="Response actions">{strip}</div></div></ms-chat-turn>"#
    )
}

const LIVE_TIMER: &str = r#"<button class="xap-inline-dialog-click turn-action-strip-meta"><span>7:22 PM</span><span class="turn-action-strip-dot">·</span><span>12.5s</span></button>"#;
const DONE_TIME: &str = r#"<span class="turn-action-strip-meta"><span>7:22 PM</span><span aria-hidden="true" class="turn-action-strip-dot">·</span><span>26.7s</span></span>"#;
const EDIT: &str = r#"<button class="toggle-edit-button ms-button-borderless" aria-label="Edit"><span class="material-symbols-outlined">edit</span></button>"#;
const AFTER_RUN: &str = r#"<button name="rerun-button" class="rerun-button" aria-label="Rerun this turn"><svg></svg></button><button class="copy-turn-button" aria-label="Copy"><span class="material-symbols-outlined">content_copy</span></button><span role="separator" class="turn-action-strip-divider"></span><span class="turn-action-strip-feedback"><button class="response-feedback-button" aria-label="Good response"><span class="material-symbols-outlined">thumb_up</span></button><button class="response-feedback-button" aria-label="Bad response"><span class="material-symbols-outlined">thumb_down</span></button></span>"#;

#[test]
fn ai_studio_turns_finish_by_their_action_strip() {
    let read = |turns: &[String]| jardin_pages::read("aistudio", turns).expect("reads");
    let mut c = Checks::default();

    // Running: the strip has the counting timer, and the run-time pill counts too.
    let running = strip_turn(
        "Half an answ",
        &format!("{LIVE_TIMER}<span class=\"model-run-time-pill\">12.5s</span>"),
    );
    let r = read(&[running]);
    c.check(
        "running: not finished",
        r["finished"].as_bool(),
        Some(false),
    );
    c.check(
        "running: the text so far, without the time",
        r["text"].as_str(),
        Some("Half an answ"),
    );

    // The run has ended (Rerun, feedback, the time) but the text is still being drawn: no Edit.
    let r = read(&[strip_turn(
        "The whole answ",
        &format!("{AFTER_RUN}{DONE_TIME}"),
    )]);
    c.check(
        "drawing: not finished",
        r["finished"].as_bool(),
        Some(false),
    );

    // Done: Edit is there, the timer is plain text. The strip's words aren't part of the answer.
    let r = read(&[strip_turn(
        "The whole answer.",
        &format!("{EDIT}{AFTER_RUN}{DONE_TIME}"),
    )]);
    c.check("done: finished", r["finished"].as_bool(), Some(true));
    c.check(
        "done: the answer alone",
        r["text"].as_str(),
        Some("The whole answer."),
    );
    c.check(
        "done: no time in the count",
        r["turnChars"].as_u64(),
        Some(17),
    );

    // Waiting with the "Thinking" shimmer and nothing else: queued, not finished.
    let waiting = r#"<ms-chat-turn class="agent-turn"><div class="chat-turn-container model render"><div class="turn-content"><span class="initial-working-label animate-shimmer">Thinking</span></div><div role="toolbar" class="turn-action-strip pinned">"#.to_string()
        + LIVE_TIMER
        + "</div></div></ms-chat-turn>";
    let r = read(&[waiting]);
    c.check("waiting: queued", r["queuedTurn"].as_bool(), Some(true));
    c.check(
        "waiting: not finished",
        r["finished"].as_bool(),
        Some(false),
    );
    c.check("waiting: no text", r["text"].as_str(), Some(""));

    // A page from before the strip still finishes by its run-time pill.
    let old = r#"<ms-chat-turn><div class="turn-content"><ms-cmark-node>Old page.</ms-cmark-node></div><div class="model-run-time-pill">2s</div></ms-chat-turn>"#;
    let r = read(&[old.to_string()]);
    c.check(
        "old page: finished by the pill",
        r["finished"].as_bool(),
        Some(true),
    );
    c.done("AI Studio's action strip");
}
