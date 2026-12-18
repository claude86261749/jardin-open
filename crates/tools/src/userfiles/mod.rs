//! The user's own tool files: `*.py` in the tools folder, each one a toolset.
//!
//! Files are written in the Tools tab or any editor and take effect at once: every read of the
//! registry checks the folder, and a file that is new or changed (its modification time, size
//! or inode) is imported again by `host.py`. Removed files are dropped. Any change also retires
//! the running copies of the host, so the next call imports the current files.

pub mod host;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::{Map, Value};

use crate::toolset::{FunctionSpec, ToolCtx, ToolError, Toolset};
use host::{CallRequest, Described, HostPool, HostProgram};

/// What identifies a version of a file on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    mtime_ns: i128,
    len: u64,
    ino: u64,
    dev: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        Some(Self {
            mtime_ns: m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128,
            len: m.len(),
            ino: m.ino(),
            dev: m.dev(),
        })
    }
}

struct Entry {
    stamp: Stamp,
    toolset: Arc<FileToolset>,
}

#[derive(Default)]
struct State {
    entries: BTreeMap<String, Entry>,
    generation: u64,
}

/// The tools folder, read again on every use.
pub struct UserFiles {
    folder: PathBuf,
    pool: Arc<HostPool>,
    state: Mutex<State>,
}

impl UserFiles {
    pub fn new(program: HostProgram) -> Self {
        Self {
            folder: program.folder.clone(),
            pool: Arc::new(HostPool::new(program)),
            state: Mutex::new(State::default()),
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Forgets what is known about one file, so the next refresh imports it again even if
    /// its stamp looks the same (a file rewritten within the clock's resolution).
    pub fn invalidate(&self, name: &str) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .remove(name);
    }

    /// Reads the folder again and returns the file toolsets in file-name order. Blocking:
    /// a changed file is imported before this returns.
    pub fn refresh(&self) -> Vec<Arc<FileToolset>> {
        let mut found: BTreeMap<String, Stamp> = BTreeMap::new();
        if let Ok(dir) = std::fs::read_dir(&self.folder) {
            for e in dir.flatten() {
                let Some(name) = e.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if !name.ends_with(".py") {
                    continue;
                }
                if let Some(stamp) = Stamp::of(&e.path()) {
                    found.insert(name, stamp);
                }
            }
        }
        // One refresh at a time: the lock is held while files are imported, so a second
        // caller waits and then finds them up to date.
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let before = state.entries.len();
        state.entries.retain(|name, _| found.contains_key(name));
        let mut changed = state.entries.len() != before;
        let stale: Vec<String> = found
            .iter()
            .filter(|(name, stamp)| state.entries.get(*name).is_none_or(|e| e.stamp != **stamp))
            .map(|(name, _)| name.clone())
            .collect();
        if !stale.is_empty() {
            changed = true;
        }
        if changed {
            state.generation += 1;
            self.pool.retire(state.generation);
        }
        if !stale.is_empty() {
            for d in self.pool.program().describe(&stale) {
                let Some(stamp) = found.get(&d.file).copied() else {
                    continue;
                };
                let toolset = Arc::new(FileToolset::new(d, self.pool.clone()));
                state
                    .entries
                    .insert(toolset.title.clone(), Entry { stamp, toolset });
            }
        }
        state.entries.values().map(|e| e.toolset.clone()).collect()
    }

    pub fn shutdown(&self) {
        self.pool.shutdown();
    }
}

/// One tool file as a toolset.
pub struct FileToolset {
    id: String,
    title: String,
    description: String,
    error: Option<String>,
    functions: Vec<FunctionSpec>,
    timeouts: HashMap<String, f64>,
    pool: Arc<HostPool>,
}

impl FileToolset {
    fn new(d: Described, pool: Arc<HostPool>) -> Self {
        let timeouts = d
            .functions
            .iter()
            .filter_map(|f| Some((f.name.clone(), f.timeout.filter(|t| *t > 0.0)?)))
            .collect();
        Self {
            id: format!("file:{}", d.file),
            title: d.file.clone(),
            description: d.description,
            error: d.error,
            functions: d.functions.iter().map(|f| f.spec()).collect(),
            timeouts,
            pool,
        }
    }
}

#[async_trait::async_trait]
impl Toolset for FileToolset {
    fn id(&self) -> &str {
        &self.id
    }
    fn title(&self) -> &str {
        &self.title
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn builtin(&self) -> bool {
        false
    }
    fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    fn functions(&self) -> &[FunctionSpec] {
        &self.functions
    }
    fn timeout(&self, name: &str, _settings: &crate::toolset::Settings) -> Option<Duration> {
        self.timeouts
            .get(name)
            .and_then(|s| Duration::try_from_secs_f64(*s).ok())
    }

    async fn call(
        &self,
        name: &str,
        args: Map<String, Value>,
        ctx: &ToolCtx,
    ) -> Result<Value, ToolError> {
        let req = CallRequest {
            file: &self.title,
            name,
            args: &args,
            chat_id: &ctx.chat_id,
            settings: ctx.settings.values(),
        };
        let answer = self.pool.call(req).await.map_err(ToolError::whole)?;
        // Files are stored even when the function then failed, as `_ctx.attach` stored them.
        for f in &answer.files {
            match base64::engine::general_purpose::STANDARD.decode(&f.b64) {
                Ok(data) => {
                    ctx.attach(&f.name, &f.mime, &data)?;
                }
                Err(e) => tracing::warn!("a tool file attached {} with bad base64: {e}", f.name),
            }
        }
        match (answer.response, answer.error) {
            (_, Some(e)) => Err(ToolError::whole(e)),
            (Some(r), None) => Ok(r),
            (None, None) => Ok(Value::Null),
        }
    }
}
