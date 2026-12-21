//! Jardin's skills: Markdown instructions (a `SKILL.md` with a name and description up top)
//! that a chat or a code session switches on.
//!
//! One library for both: the data folder's `skills/` as `<id>.md`. A chat keeps a copy of each
//! skill's text from when it starts ([`Skills::snapshot`]), and so does a code session (its copy
//! is written out as `SKILL.md` files for pi, see [`snapshot_file`]): editing or deleting a skill
//! afterwards changes neither. Chats get their skills in their instructions ([`instructions`]);
//! a code session's pi gets them as skill files.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

fn strip_chars<'a>(s: &'a str, chars: &[char]) -> &'a str {
    s.trim_matches(|c| chars.contains(&c))
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn or<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    match a {
        Some(v) if jardin_core::json::truthy(Some(v)) => Some(v),
        _ => b,
    }
}


static FRONT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\A---\s*\n(.*?)\n---\s*\n?").unwrap());
static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^#\s+(.+)$").unwrap());
static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,59}$").unwrap());
static NOT_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());

/// A skill file, read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Parsed {
    pub name: String,
    pub description: String,
    pub body: String,
}

/// A skill as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub chars: usize,
}

/// A skill with its instructions (`GET /api/skills/{id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillError {
    #[error("No such skill: {0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Io(String),
}

/// Reads a skill: YAML-like front matter (`name:`, `description:`), else the first `# heading`
/// names it, else `fallback`.
pub fn parse(text: &str, fallback: &str) -> Parsed {
    let mut name = None;
    let mut description = String::new();
    let mut body = text;
    if let Some(m) = FRONT.captures(text) {
        body = &text[m.get(0).map_or(0, |x| x.end())..];
        for line in m[1].lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let k = k.trim().to_lowercase();
            if k.is_empty() {
                continue;
            }
            let v = strip_chars(v.trim(), &['"', '\'']).to_string();
            match k.as_str() {
                "name" => name = Some(v),
                "description" => description = v,
                _ => {}
            }
        }
    }
    let name = match name.filter(|n| !n.is_empty()) {
        Some(n) => n,
        None => HEADING
            .captures(body)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_else(|| fallback.to_string()),
    };
    Parsed {
        name,
        description,
        body: body.trim().to_string(),
    }
}

/// A skill's id from its name: lower case letters, digits and dashes, up to 60.
pub fn slug(name: &str) -> String {
    let s = NOT_SLUG
        .replace_all(&name.to_lowercase(), "-")
        .trim_matches('-')
        .to_string();
    let s: String = s.chars().take(60).collect();
    if s.is_empty() { "skill".into() } else { s }
}

/// The folder of skills.
#[derive(Debug, Clone)]
pub struct Skills {
    folder: PathBuf,
}

impl Skills {
    pub fn new(folder: impl Into<PathBuf>) -> std::io::Result<Self> {
        let folder = folder.into();
        std::fs::create_dir_all(&folder)?;
        Ok(Self { folder })
    }

    fn path(&self, id: &str) -> Result<PathBuf, SkillError> {
        if !ID.is_match(id) {
            return Err(SkillError::NotFound(id.to_string()));
        }
        Ok(self.folder.join(format!("{id}.md")))
    }

    /// Every skill, by file name.
    pub fn list(&self) -> Vec<Summary> {
        let Ok(entries) = std::fs::read_dir(&self.folder) else {
            return vec![];
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            // As a glob of *.md: hidden files aren't skills.
            .filter(|p| p.extension().is_some_and(|e| e == "md"))
            .filter(|p| {
                !p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            })
            .collect();
        paths.sort();
        paths
            .into_iter()
            .filter_map(|p| {
                let id = p.file_stem()?.to_string_lossy().into_owned();
                let s = parse(&std::fs::read_to_string(&p).ok()?, &id);
                Some(Summary {
                    id,
                    name: s.name,
                    description: s.description,
                    chars: char_len(&s.body),
                })
            })
            .collect()
    }

    pub fn get(&self, id: &str) -> Result<Skill, SkillError> {
        let p = self.path(id)?;
        let text = std::fs::read_to_string(&p).map_err(|_| SkillError::NotFound(id.to_string()))?;
        let s = parse(&text, id);
        Ok(Skill {
            id: id.to_string(),
            name: s.name,
            description: s.description,
            body: s.body,
        })
    }

    /// Adds (or replaces) a skill from a `SKILL.md`'s text.
    pub fn add(&self, text: &str, filename: &str) -> Result<Summary, SkillError> {
        let stem = Path::new(filename)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let s = parse(text, if stem.is_empty() { "skill" } else { &stem });
        if s.body.is_empty() {
            return Err(SkillError::Invalid("The skill has no instructions".into()));
        }
        let id = slug(&s.name);
        std::fs::write(self.path(&id)?, text).map_err(|e| SkillError::Io(e.to_string()))?;
        Ok(Summary {
            id,
            name: s.name,
            description: s.description,
            chars: char_len(&s.body),
        })
    }

    /// Deletes a skill; chats that started with it keep their copy. A skill that isn't there is
    /// no error, an id that can't be one is.
    pub fn delete(&self, id: &str) -> Result<(), SkillError> {
        let p = self.path(id)?;
        match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(SkillError::Io(e.to_string()))
            }
            _ => Ok(()),
        }
    }

    /// The skills' text as of now, for a chat that starts with them (`ids` as the UI sends
    /// them: ids, or earlier snapshots).
    pub fn snapshot(&self, ids: &[Value]) -> Result<Vec<Value>, SkillError> {
        ids.iter()
            .map(|x| {
                let id = match x {
                    Value::Object(o) => py_str(o.get("id").unwrap_or(&Value::Null)),
                    other => py_str(other),
                };
                let s = self.get(&id).map_err(|_| SkillError::NotFound(id.clone()))?;
                Ok(json!({"id": s.id, "name": s.name, "description": s.description, "text": s.body}))
            })
            .collect()
    }
}

/// A snapshot as a `SKILL.md` file: the front matter (name and description) and the
/// instructions, as pi reads them.
pub fn snapshot_file(snapshot: &Value) -> Option<String> {
    let o = snapshot.as_object()?;
    let id = o.get("id").and_then(Value::as_str).unwrap_or("");
    if !ID.is_match(id) {
        return None;
    }
    let name = o.get("name").and_then(Value::as_str).unwrap_or(id);
    let description = o
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .replace(['\n', '\r'], " ");
    let text = o.get("text").and_then(Value::as_str).unwrap_or("");
    Some(format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}\n",
        serde_json::to_string(name).unwrap_or_else(|_| "\"skill\"".into()),
        serde_json::to_string(&description).unwrap_or_else(|_| "\"\"".into()),
        text.trim()
    ))
}

/// Writes a session's skill snapshots into `dir` as `<id>/SKILL.md`, replacing what was there;
/// returns the ids written (in order). Paths are the session's own; ids are checked slugs.
pub fn write_snapshots(dir: &Path, snapshots: &[Value]) -> std::io::Result<Vec<String>> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    let mut ids = Vec::new();
    for snap in snapshots {
        let Some(text) = snapshot_file(snap) else {
            continue;
        };
        let Some(id) = snap.get("id").and_then(Value::as_str) else {
            continue;
        };
        let d = dir.join(id);
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join("SKILL.md"), text)?;
        ids.push(id.to_string());
    }
    Ok(ids)
}

/// A snapshot's id and display name, for summaries (never its whole text).
pub fn brief(snapshot: &Value) -> Value {
    json!({
        "id": snapshot.get("id").cloned().unwrap_or(Value::Null),
        "name": snapshot.get("name").cloned().unwrap_or(Value::Null),
        "description": snapshot.get("description").cloned().unwrap_or(Value::Null),
    })
}

/// The ids of a chat's skills (ids or snapshots).
pub fn ids_of(skills: Option<&Value>) -> Vec<String> {
    skills
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|x| match x {
                    Value::Object(o) => py_str(o.get("id").unwrap_or(&Value::Null)),
                    other => py_str(other),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A chat's skills, as they go into its instructions ("" without any).
pub fn instructions(skills: Option<&Value>) -> String {
    let parts: Vec<String> = skills
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let s = s.as_object()?;
            let text = s
                .get("text")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())?;
            let name = or(s.get("name"), s.get("id"))
                .map(py_str)
                .unwrap_or_else(|| "None".into());
            let when = match s.get("description") {
                Some(d) if jardin_core::json::truthy(Some(d)) => {
                    format!("When to use: {}\n\n", py_str(d))
                }
                _ => String::new(),
            };
            Some(format!("<skill name=\"{name}\">\n{when}{text}\n</skill>"))
        })
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!(
        "These skills are switched on for this whole conversation. Follow their instructions whenever they apply:\n\n{}",
        parts.join("\n\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKILL: &str = "---\nname: \"echo-tutor\"\ndescription: \"For tests\"\n---\n\n# Echo tutor\n\nSay MOCK-SKILL-ON.\n";

    #[test]
    fn parsing() {
        let p = parse(SKILL, "x");
        assert_eq!(
            (p.name.as_str(), p.description.as_str()),
            ("echo-tutor", "For tests")
        );
        assert_eq!(p.body, "# Echo tutor\n\nSay MOCK-SKILL-ON.");
        let p = parse("# Heading name\n\nDo it.", "fallback");
        assert_eq!(p.name, "Heading name");
        assert_eq!(parse("just text", "fallback").name, "fallback");
        assert_eq!(slug("My  Skill: v2!"), "my-skill-v2");
        assert_eq!(slug("!!!"), "skill");
        assert_eq!(slug(&"a".repeat(80)).len(), 60);
    }

    #[test]
    fn snapshot_keeps_the_text_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let skills = Skills::new(dir.path()).unwrap();
        let s = skills.add(SKILL, "SKILL.md").unwrap();
        assert_eq!(s.id, "echo-tutor");
        assert_eq!(skills.list().len(), 1);
        let snap = skills.snapshot(&[json!("echo-tutor")]).unwrap();
        assert_eq!(snap[0]["text"], "# Echo tutor\n\nSay MOCK-SKILL-ON.");
        // A snapshot, given again (a fork), is read again by its id.
        assert_eq!(skills.snapshot(&snap).unwrap(), snap);
        // Deleting the skill leaves the copy; snapshotting it again is refused.
        skills.delete("echo-tutor").unwrap();
        assert_eq!(
            skills.snapshot(&[json!("echo-tutor")]).unwrap_err(),
            SkillError::NotFound("echo-tutor".into())
        );
        assert!(instructions(Some(&Value::Array(snap.clone()))).contains("Say MOCK-SKILL-ON."));
        assert_eq!(ids_of(Some(&Value::Array(snap))), vec!["echo-tutor"]);
        assert!(skills.delete("../etc").is_err());
        assert!(skills.delete("never-there").is_ok());
        assert!(
            skills.add("---\nname: x\n---\n", "").is_err(),
            "no instructions"
        );
    }

    #[test]
    fn instructions_text() {
        let s = json!([{"id": "a", "name": "A", "description": "when", "text": "do"}, {"id": "b", "text": ""}]);
        assert_eq!(
            instructions(Some(&s)),
            "These skills are switched on for this whole conversation. Follow their instructions whenever they apply:\n\n<skill name=\"A\">\nWhen to use: when\n\ndo\n</skill>"
        );
        assert_eq!(instructions(None), "");
    }
}
