//! Files a run leaves: the files an answer wrote ("File: name" + a block), the images a site
//! generated, and page dumps for answers that couldn't be read.
//!
//! - Output files are saved with your uploads (origin `output`), so they can be downloaded and
//!   attached again. A repaired answer's files are merged into what the answer had (its images
//!   and earlier files stay); a file written again under the same name replaces its cut-off copy.
//! - Page dumps go to `<data>/debug`, only on this computer; the newest 50 are kept.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use serde_json::{Value, json};

use super::Runner;
use super::answer::Start;
use super::pool::{SlotRef, lk};
use crate::settings::RunnerSettings;
use crate::store::ChatStore;
use crate::util::{local_format, py};

/// Page dumps kept in `<data>/debug`.
pub const DUMPS_KEPT: usize = 50;

/// The type an output file is saved as: by its name, as text with its charset, since an answer
/// only ever writes text (a name that suggests something else is shown as plain text; web pages
/// and SVG keep their types, to open them).
pub fn output_type(name: &str) -> String {
    let mime = py::guess_type(name).unwrap_or_else(|| "text/plain".into());
    let textual = mime.starts_with("text/")
        || mime == "image/svg+xml"
        || [
            "application/json",
            "application/xml",
            "application/javascript",
            "application/yaml",
            "application/sql",
        ]
        .contains(&mime.as_str())
        || mime.ends_with("+xml")
        || mime.ends_with("+json");
    let mime = if textual { mime } else { "text/plain".into() };
    if mime == "image/svg+xml" {
        mime
    } else {
        format!("{mime}; charset=utf-8")
    }
}

/// Saves the files an answer wrote; their ids.
pub fn save_outputs(store: &ChatStore, text: &str, cfg: &RunnerSettings) -> Vec<String> {
    if !cfg.output_files {
        return vec![];
    }
    let found = match std::panic::catch_unwind(|| jardin_pages::files_in(text)) {
        Ok(f) => f,
        Err(p) => {
            tracing::error!(
                "couldn't look for files in an answer: {}",
                crate::tasks::panic_text(&*p)
            );
            return vec![];
        }
    };
    found
        .iter()
        .filter_map(|f| {
            let f = serde_json::to_value(f).ok()?;
            let name = f.get("name").and_then(Value::as_str)?;
            let content = f.get("content").and_then(Value::as_str).unwrap_or("");
            let base = py::basename(name);
            match store.file_add(base, &output_type(name), content.as_bytes(), "output") {
                Ok(added) => Some(added.id),
                Err(e) => {
                    tracing::error!("couldn't save the output file {base}: {e:#}");
                    None
                }
            }
        })
        .collect()
}

/// `old` (an answer's files: images, earlier outputs) with `new` merged in: a new file replaces
/// an old output of the same name in place, others are added after.
pub fn merge_outputs(store: &ChatStore, old: &[String], new: &[String]) -> Vec<String> {
    let name_of = |id: &str| store.file(id).ok().flatten().map(|f| (f.name, f.origin));
    let mut out: Vec<String> = old.to_vec();
    for id in new {
        if out.contains(id) {
            continue;
        }
        let new_name = name_of(id).map(|(n, _)| n);
        let same = out.iter().position(|o| {
            name_of(o)
                .is_some_and(|(n, origin)| origin == "output" && Some(&n) == new_name.as_ref())
        });
        match same {
            Some(i) => out[i] = id.clone(),
            None => out.push(id.clone()),
        }
    }
    out
}

/// Keeps the newest `keep` dumps in `dir`.
pub fn prune_dumps(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dumps: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            (
                std::fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH),
                p,
            )
        })
        .collect();
    if dumps.len() <= keep {
        return;
    }
    // Newest first; the names start with their time, which breaks ties.
    dumps.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    for (_, p) in dumps.into_iter().skip(keep) {
        if let Err(e) = std::fs::remove_file(&p) {
            tracing::warn!("couldn't remove the old page dump {}: {e}", p.display());
        }
    }
}

impl Runner {
    /// Saves the images the site made with the answer; their ids.
    pub(crate) async fn save_images(self: &Arc<Self>, s: &SlotRef, start: &Start) -> Vec<String> {
        let (tid, provider) = {
            let g = lk(s);
            (g.tab_id, g.provider.clone())
        };
        let r = match self
            .cmd(
                "grabImages",
                json!({"before": start.before}),
                60.0,
                Some(tid),
            )
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("couldn't save the generated images: {}", e.message);
                return vec![];
            }
        };
        let stamp = local_format(self.now(), "%Y%m%d-%H%M%S");
        let mut ids = Vec::new();
        for (i, im) in r
            .get("images")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(b64) = im.get("b64").and_then(Value::as_str) else {
                continue;
            };
            let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
            let Ok(data) = base64::engine::general_purpose::STANDARD.decode(clean) else {
                continue;
            };
            let mime = im
                .get("type")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .unwrap_or("image/png");
            let name = format!(
                "{provider}-image-{stamp}-{}{}",
                i + 1,
                py::image_extension(mime)
            );
            match self.store.file_add(&name, mime, &data, "output") {
                Ok(f) => ids.push(f.id),
                Err(e) => tracing::error!("couldn't save the generated image {name}: {e:#}"),
            }
        }
        ids
    }

    /// Saves the run's turns as the page shows them (HTML included) to `<data>/debug`, to find
    /// out why an answer couldn't be read. Only on this computer; returns the file's path.
    pub(crate) async fn save_dump(
        &self,
        s: &SlotRef,
        mid: &str,
        start: &Start,
        why: &str,
    ) -> Option<String> {
        let tid = lk(s).tab_id;
        let dump = match self
            .cmd("dump", json!({"before": start.before}), 15.0, Some(tid))
            .await
        {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("couldn't save the page for message {mid}: {}", e.message);
                return None;
            }
        };
        let mut doc = serde_json::Map::new();
        doc.insert("why".into(), json!(why));
        doc.insert("message".into(), json!(mid));
        if let Value::Object(d) = dump {
            doc.extend(d);
        }
        let write = || -> std::io::Result<PathBuf> {
            std::fs::create_dir_all(&self.debug_dir)?;
            let path = self.debug_dir.join(format!(
                "{}-{why}-{mid}.json",
                local_format(self.now(), "%Y%m%d-%H%M%S")
            ));
            std::fs::write(
                &path,
                serde_json::to_string_pretty(&Value::Object(doc)).unwrap_or_default(),
            )?;
            Ok(path)
        };
        match write() {
            Ok(path) => {
                tracing::warn!("saved the page of message {mid} to {}", path.display());
                prune_dumps(&self.debug_dir, DUMPS_KEPT);
                Some(path.display().to_string())
            }
            Err(e) => {
                tracing::warn!("couldn't save the page for message {mid}: {e}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_types() {
        assert_eq!(output_type("a/out.txt"), "text/plain; charset=utf-8");
        assert_eq!(output_type("page.html"), "text/html; charset=utf-8");
        assert_eq!(output_type("d.json"), "application/json; charset=utf-8");
        assert_eq!(output_type("x.svg"), "image/svg+xml");
        assert_eq!(output_type("Makefile"), "text/plain; charset=utf-8");
        assert_eq!(output_type("fake.png"), "text/plain; charset=utf-8");
    }

    #[test]
    fn only_the_newest_dumps_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..55 {
            std::fs::write(
                dir.path()
                    .join(format!("20261218-1200{i:02}-unreadable-m.json")),
                "{}",
            )
            .unwrap();
        }
        std::fs::write(dir.path().join("notes.txt"), "mine").unwrap();
        prune_dumps(dir.path(), DUMPS_KEPT);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left.len(), 51);
        assert_eq!(
            left[0], "20261218-120005-unreadable-m.json",
            "the oldest went"
        );
        assert!(left.contains(&"notes.txt".to_string()));
    }

    #[test]
    fn files_an_answer_wrote_are_saved() {
        // Through jardin_pages::files_in, as the runner calls it.
        let dir = tempfile::tempdir().unwrap();
        let s = ChatStore::new(
            jardin_store::Db::memory().unwrap(),
            dir.path(),
            Arc::new(crate::testing::FakeClock::at(1.0)),
        )
        .unwrap();
        let text = "Here it is.\n\nFile: `dir/out.txt`\n~~~~text\nline one\nline two\n~~~~\n";
        let ids = save_outputs(&s, text, &RunnerSettings::default());
        assert_eq!(ids.len(), 1);
        let f = s.file(&ids[0]).unwrap().unwrap();
        assert_eq!(
            (f.name.as_str(), f.mime.as_str(), f.origin.as_str()),
            ("out.txt", "text/plain; charset=utf-8", "output")
        );
        assert_eq!(s.file_bytes(&ids[0]).unwrap(), b"line one\nline two\n");
        let off = RunnerSettings {
            output_files: false,
            ..Default::default()
        };
        assert!(save_outputs(&s, text, &off).is_empty());
    }

    #[test]
    fn repaired_files_are_merged() {
        let dir = tempfile::tempdir().unwrap();
        let s = ChatStore::new(
            jardin_store::Db::memory().unwrap(),
            dir.path(),
            Arc::new(crate::testing::FakeClock::at(1.0)),
        )
        .unwrap();
        let img = s
            .file_add("gemini-image-1.png", "image/png", b"png", "output")
            .unwrap()
            .id;
        let cut = s
            .file_add("out.txt", "text/plain", b"line one\n", "output")
            .unwrap()
            .id;
        let other = s
            .file_add("keep.md", "text/markdown", b"k", "output")
            .unwrap()
            .id;
        let full = s
            .file_add("out.txt", "text/plain", b"line one\nline two\n", "output")
            .unwrap()
            .id;
        let extra = s
            .file_add("new.md", "text/markdown", b"n", "output")
            .unwrap()
            .id;
        let merged = merge_outputs(
            &s,
            &[img.clone(), cut, other.clone()],
            &[full.clone(), other.clone(), extra.clone()],
        );
        assert_eq!(merged, vec![img, full, other, extra]);
    }
}
