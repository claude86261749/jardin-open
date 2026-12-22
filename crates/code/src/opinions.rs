//! The opinionated defaults that start the global code system instruction setting.
//!
//! They used to be woven into every session's generated `AGENTS.md`/`GEMINI.md`. The generated
//! file now contains only factual workspace/session information; these entries are separate so a
//! changed default can be shown to the user one by one, and either dismissed or appended to the
//! system instruction they keep.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpinionDefault {
    pub id: &'static str,
    pub label: &'static str,
    pub text: &'static str,
}

/// Each opinion is separate: changing one doesn't silently rewrite the others.
pub const OPINION_DEFAULTS: &[OpinionDefault] = &[
    OpinionDefault {
        id: "project-folder",
        label: "Project folder",
        text: r#"The project folder must never become a git repository:

- Don't run `git init` in the project folder, or in any folder of it outside the repositories.
- Don't add the project folder, or files from it, to a repository, and don't commit them.
- Don't make folders here named like a repository (each one is mounted here by its name)."#,
    },
    OpinionDefault {
        id: "code-in-repositories",
        label: "Where code goes",
        text: "Anything that belongs to the code goes in a repository and is committed there, because the project folder is not version controlled and isn't part of any repository.",
    },
    OpinionDefault {
        id: "big-files",
        label: "Big files",
        text: "Big files (data, downloads, models, build caches) belong in the project folder, outside the repositories, not in git.",
    },
    OpinionDefault {
        id: "github-workflow",
        label: "Commits and pull requests",
        text: r#"Work and commit in the repository; when the task is done, push the branch and open a pull request for each repository you changed:

    git push origin HEAD
    pr open --repo NAME --title "What changed" <<'EOF'
    Why, what, and how it was checked.
    EOF"#,
    },
    OpinionDefault {
        id: "merge-policy",
        label: "Merging or closing pull requests",
        text: r#"The user reviews and merges pull requests on GitHub. You may merge or close a pull request in an attached repository only when the user explicitly asks for it, in this conversation:

    pr merge --repo NAME --number N --asked "the user's words asking for it"
    pr close --repo NAME --number N --asked "the user's words asking for it"

Never merge or close on your own: not to finish a task, not because the tests pass, not because the user approved the change or said "looks good" without asking you to merge or close. If in doubt, ask. `--asked` is recorded with the action; `pr status` shows all pull requests in the attached repositories and their state."#,
    },
    OpinionDefault {
        id: "image-replies",
        label: "Showing images",
        text: r#"Whenever the user asks for a screenshot or wants to see an image (a plot you made, a screenshot, a diagram, a picture you found), save it in the project folder and show it in your reply with Markdown image syntax, on a line of its own, its path relative to this folder or absolute:

    ![Loss per epoch](myrepo/out/loss.png)

Download an image from the web here first so it can be shown."#,
    },
];

/// The most the global system instruction setting may hold.
pub const SYSTEM_INSTRUCTION_MAX_CHARS: usize = 100_000;

pub fn default_text() -> String {
    OPINION_DEFAULTS
        .iter()
        .map(|o| o.text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn seen_now(defaults: &[OpinionDefault]) -> BTreeMap<String, String> {
    defaults
        .iter()
        .map(|o| (o.id.to_string(), o.text.to_string()))
        .collect()
}

pub fn defaults_json(defaults: &[OpinionDefault]) -> Value {
    Value::Array(
        defaults
            .iter()
            .map(|o| json!({"id": o.id, "label": o.label, "text": o.text}))
            .collect(),
    )
}

/// The persisted setting: the user's text and the default texts they have already seen/dismissed.
/// `text: None` means the setting was never initialized and starts from the current defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemInstruction {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub seen: BTreeMap<String, String>,
}

impl SystemInstruction {
    pub fn fresh(defaults: &[OpinionDefault]) -> Self {
        Self {
            text: Some(default_text()),
            seen: seen_now(defaults),
        }
    }

    pub fn changed<'a>(&self, defaults: &'a [OpinionDefault]) -> Vec<&'a OpinionDefault> {
        defaults
            .iter()
            .filter(|o| self.seen.get(o.id).map(String::as_str) != Some(o.text))
            .collect()
    }

    pub fn info(&self, defaults: &[OpinionDefault]) -> Value {
        let changed = self.changed(defaults);
        json!({
            "text": self.text.clone().unwrap_or_default(),
            "opinion_defaults": defaults_json(defaults),
            "changed": changed
                .iter()
                .map(|o| json!({"id": o.id, "label": o.label, "text": o.text}))
                .collect::<Vec<_>>(),
            "warning": !changed.is_empty(),
            "max_chars": SYSTEM_INSTRUCTION_MAX_CHARS,
        })
    }

    pub fn dismiss(&mut self, defaults: &[OpinionDefault]) {
        self.seen = seen_now(defaults);
    }

    pub fn append_changed(&mut self, defaults: &[OpinionDefault]) {
        let changed = self.changed(defaults);
        if !changed.is_empty() {
            let added = changed
                .iter()
                .map(|o| o.text)
                .collect::<Vec<_>>()
                .join("\n\n");
            let text = self.text.clone().unwrap_or_default();
            self.text = Some(if text.trim().is_empty() {
                added
            } else {
                format!("{}\n\n{}", text.trim_end(), added)
            });
        }
        self.dismiss(defaults);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_separate_labeled_entries() {
        assert!(OPINION_DEFAULTS.len() > 1);
        let mut ids: Vec<&str> = OPINION_DEFAULTS.iter().map(|o| o.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), OPINION_DEFAULTS.len());
        for o in OPINION_DEFAULTS {
            assert!(!o.label.is_empty() && !o.text.is_empty(), "{}", o.id);
        }
    }

    #[test]
    fn changed_defaults_warn_until_dismissed_or_appended() {
        let mut newer: Vec<OpinionDefault> = OPINION_DEFAULTS.to_vec();
        newer[1].text = "New text for one opinion.";
        newer.push(OpinionDefault {
            id: "new-one",
            label: "A new opinion",
            text: "New opinion text.",
        });

        let mut s = SystemInstruction::fresh(OPINION_DEFAULTS);
        assert!(s.info(OPINION_DEFAULTS)["changed"].as_array().unwrap().is_empty());

        let info = s.info(&newer);
        assert_eq!(info["warning"], true);
        let changed = info["changed"].as_array().unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(changed[0]["id"], "code-in-repositories");
        assert_eq!(changed[1]["id"], "new-one");

        // Saving the text doesn't silently clear the warning.
        s.text = Some("mine".into());
        assert_eq!(s.info(&newer)["warning"], true);

        // Dismissing marks them seen without changing the text.
        s.dismiss(&newer);
        assert_eq!(s.info(&newer)["warning"], false);
        assert_eq!(s.text.as_deref(), Some("mine"));

        // Appending only appends changed defaults, then marks them seen.
        let mut s = SystemInstruction::fresh(OPINION_DEFAULTS);
        s.append_changed(&newer);
        let text = s.text.as_deref().unwrap();
        assert!(text.contains("New text for one opinion."));
        assert!(text.contains("New opinion text."));
        assert_eq!(s.info(&newer)["warning"], false);
    }
}
