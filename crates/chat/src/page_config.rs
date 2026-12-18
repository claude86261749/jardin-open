//! Selector overrides for the extension: where things are on the pages is data.
//!
//! The extension finds buttons, boxes and menus with CSS selectors (the `S` table in
//! `content.js` for AI Studio, `G` in `gemini.js` for the Gemini app, `C` in `colab.js` for
//! Colab). Any of them can be overridden without touching the extension: the overrides shipped
//! with the server (`page-config.json` in this crate), then the data folder's
//! `page-config.json`, are sent to the extension when it connects and on
//! `POST /api/page-config/reload`.

use std::path::Path;

use serde_json::{Map, Value, json};

/// The overrides shipped with the server.
pub const SHIPPED: &str = include_str!("../page-config.json");

/// The sites the extension has selector tables for.
pub const SITES: [&str; 3] = ["aistudio", "gemini", "colab"];

/// Lays the selector overrides of `sources` over each other, in order. Only text values are
/// selectors; a source that isn't valid JSON is skipped (and logged).
pub fn merge(sources: &[(&str, Option<String>)]) -> Value {
    let mut out = Map::new();
    for (name, text) in sources {
        let Some(text) = text else { continue };
        let cfg: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("{name} isn't valid JSON: {e}");
                continue;
            }
        };
        for site in SITES {
            let entry = out
                .entry(site.to_string())
                .or_insert_with(|| json!({"selectors": {}}));
            let sel = cfg
                .get(site)
                .and_then(|s| s.get("selectors"))
                .and_then(Value::as_object);
            for (k, v) in sel.into_iter().flatten() {
                if v.is_string() {
                    entry["selectors"][k] = v.clone();
                }
            }
        }
    }
    Value::Object(out)
}

/// The overrides now: the shipped ones, then the data folder's.
pub fn page_config(data: &Path) -> Value {
    let path = data.join("page-config.json");
    let local = std::fs::read_to_string(&path).ok();
    merge(&[
        ("the shipped page-config.json", Some(SHIPPED.to_string())),
        (&path.display().to_string(), local),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_are_laid_over_each_other() {
        let local = r#"{"aistudio": {"selectors": {"prompt": "ms-prompt-box textarea", "bad": 5}}, "gemini": {}}"#;
        let v = merge(&[
            ("shipped", Some(SHIPPED.to_string())),
            ("local", Some(local.to_string())),
        ]);
        assert_eq!(
            v["aistudio"]["selectors"],
            json!({"prompt": "ms-prompt-box textarea"})
        );
        assert_eq!(v["gemini"]["selectors"], json!({}));
        assert_eq!(v["colab"]["selectors"], json!({}));
        let later = r#"{"aistudio": {"selectors": {"prompt": "textarea"}}}"#;
        let v = merge(&[
            ("a", Some(local.to_string())),
            ("b", Some(later.to_string())),
            ("broken", Some("{".into())),
        ]);
        assert_eq!(v["aistudio"]["selectors"]["prompt"], "textarea");
        assert_eq!(merge(&[("missing", None)]), json!({}));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("page-config.json"), local).unwrap();
        assert_eq!(
            page_config(dir.path())["aistudio"]["selectors"]["prompt"],
            "ms-prompt-box textarea"
        );
        assert_eq!(
            page_config(&dir.path().join("none"))["aistudio"]["selectors"],
            json!({})
        );
    }
}
