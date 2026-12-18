use super::*;

const KEY: &str = "abababababababababababababababababababababababababababababababab";

/// Made by the end-to-end test's `make_batch()`: Python's tarfile, sealed by `openssl enc`.
const PYTHON_BATCH: &[u8] = include_bytes!("../../tests/fixtures/python-batch.tar.gz.enc");

fn known() -> Vec<String> {
    vec![
        "Code execution".into(),
        "Function calling".into(),
        "URL context".into(),
    ]
}

#[test]
fn reads_a_batch_python_and_openssl_made() {
    let p = parse(PYTHON_BATCH, KEY, &known()).unwrap();
    assert_eq!(p.root, "testbatch");
    assert_eq!(p.manifest["title"], "Test batch");
    assert_eq!(p.conversations.len(), 2);
    let c = &p.conversations[0];
    assert_eq!(c.id, "0001-photo");
    assert_eq!(
        c.message,
        "Shared task text.\n\n---\n\nDescribe the photo. MARK-0001"
    );
    assert_eq!(c.attachments[0].name, "target.png");
    assert_eq!(c.attachments[0].mime, "image/png");
    assert_eq!(c.attachments[0].data, b"\x89PNG\r\n\x1a\nfake");
    assert_eq!(
        p.conversations[1].message,
        "Shared task text.\n\n---\n\nJust text {{missing.md}} MARK-0002"
    );
    assert_eq!(
        p.warnings,
        vec!["prompts/0002-text/prompt.md: no file for {{missing.md}}; left as is".to_string()]
    );
    let s = Value::Object(p.settings);
    assert_eq!(s["model"], "gemini-3.8-flash");
    assert_eq!(s["system"], "Batch system.");
    assert_eq!(s["controls"]["select:Thinking Level"], "Medium");
    assert_eq!(s["controls"]["number:maxOutputTokens"], 2048);
    assert_eq!(s["controls"]["switch:Code execution"], true);
    // Every switch it could mean is set, off unless listed.
    for off in [
        "Function calling",
        "URL context",
        "Structured outputs",
        "Grounding with Google Search",
        "Browse the url context",
    ] {
        assert_eq!(s["controls"][format!("switch:{off}")], false, "{off}");
    }
}

#[test]
fn wrong_keys_and_broken_archives() {
    assert_eq!(
        parse(PYTHON_BATCH, "wrong", &[]).unwrap_err().0,
        "Couldn't unpack the archive. Is the key right?"
    );
    assert!(
        parse(b"plain", KEY, &[])
            .unwrap_err()
            .0
            .contains("Salted__")
    );
    let mut files = BTreeMap::new();
    files.insert(
        "batch.json".to_string(),
        br#"{"format": "other/2", "conversations": []}"#.to_vec(),
    );
    let sealed = archive::encrypt(&archive::write_tar("x", &files, 0).unwrap(), KEY);
    assert_eq!(
        parse(&sealed, KEY, &[]).unwrap_err().0,
        "Unsupported format 'other/2'; expected 'aistudio-batch/1'"
    );
    files.insert(
        "batch.json".to_string(),
        br#"{"format": "aistudio-batch/1", "conversations": [{"id": "a/b", "message": "m"}]}"#
            .to_vec(),
    );
    let sealed = archive::encrypt(&archive::write_tar("x", &files, 0).unwrap(), KEY);
    assert_eq!(
        parse(&sealed, KEY, &[]).unwrap_err().0,
        "Conversation ids must be present, unique and contain no '/'"
    );
}

#[test]
fn unsafe_paths_are_refused() {
    let mut b = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let mut h = tar::Header::new_gnu();
    h.set_size(1);
    // `set_path` refuses "..", so write the name into the header by hand.
    h.as_old_mut().name[..9].copy_from_slice(b"../escape");
    h.set_cksum();
    b.append(&h, &b"x"[..]).unwrap();
    let gz = b.into_inner().unwrap().finish().unwrap();
    assert_eq!(
        archive::read_tar(&gz).unwrap_err().0,
        "Unsafe path in archive: ../escape"
    );
}

#[test]
fn export_round_trip() {
    let mut results = BTreeMap::new();
    results.insert(
        "0001-photo".to_string(),
        json!({"status": "done", "text": "Ånswer", "tries": 1}),
    );
    let (root, sealed) = export(PYTHON_BATCH, KEY, &results, 1_700_000_000).unwrap();
    assert_eq!(root, "testbatch");
    assert!(sealed.starts_with(b"Salted__"));
    // What came in is all still there, with the result next to it, under the same key.
    let (root2, files) = archive::read_tar(&archive::decrypt(&sealed, KEY).unwrap()).unwrap();
    assert_eq!(root2, "testbatch");
    let (_, original) = archive::read_tar(&archive::decrypt(PYTHON_BATCH, KEY).unwrap()).unwrap();
    for (k, v) in &original {
        assert_eq!(files.get(k), Some(v), "{k}");
    }
    let r: Value = serde_json::from_slice(&files["results/0001-photo.json"]).unwrap();
    assert_eq!(r["text"], "Ånswer");
    // The exported archive is a batch again (results and all).
    let again = parse(&sealed, KEY, &[]).unwrap();
    assert_eq!(again.conversations.len(), 2);
    assert!(export(PYTHON_BATCH, "wrong", &results, 0).is_err());
}

#[test]
fn placeholders_nest_and_stop() {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    files.insert("a.md".into(), b"A {{b.md}}\n".to_vec());
    files.insert("b.md".into(), b"B {{ d/c.md }}\n\n".to_vec());
    files.insert("d/c.md".into(), b"C\n".to_vec());
    files.insert("loop.md".into(), b"{{loop.md}}".to_vec());
    let mut w = vec![];
    assert_eq!(render(&files, "a.md", None, &mut w, 0).unwrap(), "A B C\n");
    assert!(
        render(&files, "loop.md", None, &mut w, 0)
            .unwrap_err()
            .0
            .contains("nest too deeply")
    );
    // The conversation's folder first.
    files.insert("conv/c.md".into(), b"conv C".to_vec());
    files.insert("x.md".into(), b"{{c.md}}".to_vec());
    files.insert("c.md".into(), b"top C".to_vec());
    assert_eq!(
        render(&files, "x.md", Some("conv"), &mut w, 0).unwrap(),
        "conv C"
    );
    assert_eq!(render(&files, "x.md", None, &mut w, 0).unwrap(), "top C");
}

#[test]
fn schemas_switch_structured_outputs_on() {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    files.insert("s.json".into(), b" {\"type\": \"object\"}\n".to_vec());
    let m = json!({"schema": "s.json", "settings": {"tools": []}});
    let s = settings_from_batch(m.as_object().unwrap(), &files, &mut vec![], &[]).unwrap();
    assert_eq!(s["texts"]["Structured outputs"], "{\"type\": \"object\"}");
    assert_eq!(s["controls"]["switch:Structured outputs"], true);
    files.insert("s.json".into(), b"{nope".to_vec());
    assert!(
        settings_from_batch(m.as_object().unwrap(), &files, &mut vec![], &[])
            .unwrap_err()
            .0
            .starts_with("s.json isn't valid JSON")
    );
}
