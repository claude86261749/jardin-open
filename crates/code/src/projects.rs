//! Projects: a name, the repositories its new sessions start with, and a folder of its own that
//! is kept (`<data>/projects/<name>/`). The project folder is the session's working folder in
//! its sandbox; it keeps the clones of the repositories (each with its origin on GitHub), and
//! each repository a session works on is mounted inside it by its name. The folder itself isn't
//! a git repository and must never become one (the session's instructions say so).

use std::path::{Path, PathBuf};

use jardin_core::{ApiError, ApiResult};
use jardin_store::Db;
use serde_json::{Value, json};

use crate::consts::RESERVED;

pub struct Projects {
    pub dir: PathBuf,
    db: Db,
}

/// A project's name is its folder's: letters, digits, '.', '_' and '-', up to 64.
pub fn check(name: &str) -> ApiResult<()> {
    if jardin_core::names::NAME.is_match(name) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "A project name is letters, digits, '.', '_' and '-' (up to 64), starting with a letter or digit",
        ))
    }
}

impl Projects {
    pub fn new(dir: PathBuf, db: Db) -> Self {
        Self { dir, db }
    }

    pub fn dir_of(&self, name: &str) -> ApiResult<PathBuf> {
        check(name)?;
        Ok(self.dir.join(name))
    }

    fn row(&self, name: &str) -> ApiResult<serde_json::Map<String, Value>> {
        self.db
            .q1("select * from code_projects where name=?", [name])?
            .ok_or_else(|| ApiError::not_found("No such project"))
    }

    pub fn exists(&self, name: &str) -> bool {
        self.row(name).is_ok()
    }

    fn info(&self, mut r: serde_json::Map<String, Value>, running: &dyn Fn(&str) -> bool) -> Value {
        let name = r
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let repos = jardin_core::json::parse_or(r.get("repos").and_then(Value::as_str), json!([]));
        r.insert("repos".into(), repos);
        r.insert("path".into(), self.dir.join(&name).to_string_lossy().into());
        let ids: Vec<String> = self
            .db
            .q("select id from code_sessions where project=?", [&name])
            .unwrap_or_default()
            .into_iter()
            .filter_map(|x| x.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        r.insert("sessions".into(), ids.len().into());
        r.insert(
            "running".into(),
            ids.iter().filter(|i| running(i)).count().into(),
        );
        Value::Object(r)
    }

    pub fn list(&self, running: &dyn Fn(&str) -> bool) -> Vec<Value> {
        self.db
            .q(
                "select * from code_projects order by name collate nocase",
                [],
            )
            .unwrap_or_default()
            .into_iter()
            .map(|r| self.info(r, running))
            .collect()
    }

    pub fn get(&self, name: &str, running: &dyn Fn(&str) -> bool) -> ApiResult<Value> {
        Ok(self.info(self.row(name)?, running))
    }

    /// The repositories a project starts its sessions with: valid names, each once. The folder
    /// itself holds the clones (their origin on GitHub); a session that attaches one checks it
    /// there.
    pub fn check_repos(repos: &[Value]) -> ApiResult<Vec<Value>> {
        let mut out: Vec<Value> = Vec::new();
        for r in repos {
            let (name, base) = match r {
                Value::String(s) => (s.clone(), String::new()),
                Value::Object(o) => (
                    o.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    o.get("base")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                ),
                _ => (String::new(), String::new()),
            };
            jardin_core::names::check_name("repository", &name)?;
            if RESERVED.contains(&name.to_lowercase().as_str()) {
                return Err(ApiError::bad_request(format!(
                    "A repository named {name} can't go in a project folder (the session's GEMINI.md or AGENTS.md is there)"
                )));
            }
            let base: String = base.chars().take(200).collect();
            if base.starts_with('-')
                || base.bytes().any(|b| b.is_ascii_whitespace() || b < 0x20)
            {
                return Err(ApiError::bad_request(format!(
                    "That isn't a branch name: {base:?}"
                )));
            }
            if !out.iter().any(|x| x["name"] == name) {
                out.push(json!({"name": name, "base": base}));
            }
        }
        Ok(out)
    }

    /// A project: its folder (made, or an existing one under projects/ taken as it is) and the
    /// repositories its new sessions start with.
    pub fn create(&self, name: &str, description: &str, repos: &[Value]) -> ApiResult<()> {
        let name = name.trim();
        let folder = self.dir_of(name)?;
        if self
            .db
            .q1(
                "select 1 from code_projects where name=? collate nocase",
                [name],
            )?
            .is_some()
        {
            return Err(ApiError::bad_request(format!(
                "A project {name:?} already exists"
            )));
        }
        let repos = Self::check_repos(repos)?;
        if folder.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            return Err(ApiError::bad_request(format!(
                "{} is there, and isn't a folder",
                folder.display()
            )));
        }
        std::fs::create_dir_all(&folder)?;
        let now = jardin_core::time::now();
        let description: String = description.trim().chars().take(2000).collect();
        self.db.exec(
            "insert into code_projects(name, description, repos, created, updated) values(?,?,?,?,?)",
            jardin_store::params![name, description, Value::Array(repos).to_string(), now, now],
        )?;
        Ok(())
    }

    pub fn update(
        &self,
        name: &str,
        description: Option<&str>,
        repos: Option<&[Value]>,
    ) -> ApiResult<()> {
        self.row(name)?;
        let now = jardin_core::time::now();
        if let Some(d) = description {
            let d: String = d.trim().chars().take(2000).collect();
            self.db.exec(
                "update code_projects set description=?, updated=? where name=?",
                jardin_store::params![d, now, name],
            )?;
        }
        if let Some(r) = repos {
            let r = Value::Array(Self::check_repos(r)?).to_string();
            self.db.exec(
                "update code_projects set repos=?, updated=? where name=?",
                jardin_store::params![r, now, name],
            )?;
        }
        Ok(())
    }

    /// Only a project without sessions. Its folder stays unless `files`: a project made again
    /// with the same name takes it up as it is.
    pub fn delete(&self, name: &str, files: bool, running: &dyn Fn(&str) -> bool) -> ApiResult<()> {
        let p = self.get(name, running)?;
        let n = p["sessions"].as_u64().unwrap_or(0);
        if n > 0 {
            return Err(ApiError::bad_request(format!(
                "{name} has {n} session{}: delete them first",
                if n > 1 { "s" } else { "" }
            )));
        }
        self.db
            .exec("delete from code_projects where name=?", [name])?;
        if files {
            let root = crate::fsx::SafeDir::open(&self.dir)
                .map_err(|e| ApiError::internal(e.to_string()))?;
            root.remove_tree(name)
                .map_err(|e| ApiError::internal(e.to_string()))?;
        }
        Ok(())
    }

    /// What is in the project folder, its first level (symlinks shown as links, not followed).
    pub fn files(&self, name: &str, limit: usize) -> ApiResult<Vec<Value>> {
        self.row(name)?;
        let d = self.dir_of(name)?;
        let Ok(dir) = crate::fsx::SafeDir::open(&d) else {
            return Ok(Vec::new());
        };
        let mut entries = dir.list().map_err(|e| ApiError::internal(e.to_string()))?;
        entries.sort_by(|a, b| {
            let da = a.1 == rustix::fs::FileType::Directory;
            let db = b.1 == rustix::fs::FileType::Directory;
            db.cmp(&da)
                .then(a.0.to_lowercase().cmp(&b.0.to_lowercase()))
        });
        Ok(entries
            .into_iter()
            .take(limit)
            .filter_map(|(n, kind)| {
                let st = std::fs::symlink_metadata(d.join(&n)).ok()?;
                let mtime = st.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
                let is_dir = kind == rustix::fs::FileType::Directory;
                let is_link = kind == rustix::fs::FileType::Symlink;
                let is_file = kind == rustix::fs::FileType::RegularFile;
                Some(json!({"name": n, "dir": is_dir, "link": is_link, "size": if is_file { Some(st.len()) } else { None }, "mtime": mtime}))
            })
            .collect())
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

pub fn is_reserved(name: &str) -> bool {
    RESERVED.contains(&name.to_lowercase().as_str())
}

pub fn exists_dir(p: &Path) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.is_dir())
}
