//! The shell sandbox toolset: runs any command or program in an isolated Linux sandbox, with
//! a workspace per chat (`/work`) and file functions on it.
//!
//! See [`sandbox`] for the isolation and the limits, [`workspace`] for where files live and
//! how paths are kept inside the workspace.

pub mod procs;
pub mod sandbox;
pub mod workspace;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::pyfmt;
use crate::toolset::{
    BuiltinSpec, FunctionSpec, Settings, Status, ToolCtx, ToolError, Toolset, parse_args,
};
use sandbox::{Limits, SandboxEnv};
use workspace::Workspaces;

/// Files `shell_show_file` shows as what they are; others are text or a download.
const SHOWN: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
    ("pdf", "application/pdf"),
];

pub struct Shell {
    spec: BuiltinSpec,
    env: SandboxEnv,
    workspaces: Workspaces,
    /// One command at a time per chat.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Shell {
    /// Workspaces go in `<data>/sandbox`, or `$JARDIN_SANDBOX_DIR`.
    pub fn new(data: &Path) -> Self {
        let root = std::env::var_os("JARDIN_SANDBOX_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self::with_root(root.unwrap_or_else(|| data.join("sandbox")))
    }

    pub fn with_root(root: PathBuf) -> Self {
        Self {
            spec: BuiltinSpec::parse(include_str!("toolset.json")),
            env: SandboxEnv::from_env(),
            workspaces: Workspaces::new(root),
            locks: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self, chat_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(chat_id.to_string())
            .or_default()
            .clone()
    }

    fn workspace(&self, ctx: &ToolCtx) -> Result<workspace::Workspace, ToolError> {
        self.workspaces
            .open(&ctx.chat_id, ctx.settings.num("keep_days"))
    }

    async fn run(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            command: String,
            #[serde(default)]
            stdin: String,
            #[serde(default)]
            timeout: f64,
        }
        let a: A = parse_args("shell_run", args)?;
        let st = Toolset::status(self, &ctx.settings).unwrap_or_else(|| Status::not_ok(""));
        if !st.ok {
            return Err(ToolError::runtime(st.detail));
        }
        let lock = self.lock(&ctx.chat_id);
        let _one_at_a_time = lock.lock().await;
        let ws = self.workspace(ctx)?;
        let etc = self.workspaces.etc().map_err(ToolError::runtime)?;
        let limits = Limits::from(&ctx.settings);
        let timeout = (a.timeout > 0.0).then_some(a.timeout);
        sandbox::run(
            &self.env, &ws.path, &etc, &a.command, &a.stdin, &limits, timeout,
        )
        .await
    }

    fn write_file(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            path: String,
            content: String,
        }
        let a: A = parse_args("shell_write_file", args)?;
        let ws = self.workspace(ctx)?;
        let data = a.content.as_bytes();
        if data.len() as f64 > ctx.settings.num("max_file_mb") * 1024.0 * 1024.0 {
            return Err(ToolError::value(
                "the file is larger than the sandbox allows",
            ));
        }
        let written = ws.write(&a.path, data)?;
        Ok(json!({"written": written, "bytes": data.len()}))
    }

    fn read_file(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            path: String,
            #[serde(default)]
            offset: i64,
            #[serde(default = "max_chars")]
            max_chars: i64,
        }
        fn max_chars() -> i64 {
            20000
        }
        let a: A = parse_args("shell_read_file", args)?;
        let ws = self.workspace(ctx)?;
        let (raw, _) = ws.read(&a.path, None)?;
        if raw[..raw.len().min(8192)].contains(&0) {
            return Ok(
                json!({"path": a.path, "bytes": raw.len(), "note": "a binary file; use shell_run to inspect it"}),
            );
        }
        let text = String::from_utf8_lossy(&raw);
        let n = a.max_chars.clamp(1, 100000) as usize;
        let total = text.chars().count();
        let offset = a.offset.max(0) as usize;
        let part = pyfmt::slice_chars(&text, offset, n);
        let mut out = json!({"path": a.path, "content": part, "characters": total});
        if offset + n < total {
            out["next_offset"] = json!(offset + n);
        }
        Ok(out)
    }

    fn show_file(&self, args: Map<String, Value>, ctx: &ToolCtx) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        struct A {
            path: String,
        }
        let a: A = parse_args("shell_show_file", args)?;
        let ws = self.workspace(ctx)?;
        let (data, name) = ws.read(&a.path, Some((50 * 1024 * 1024, "the file is over 50 MB")))?;
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let mime = SHOWN
            .iter()
            .find(|(e, _)| *e == ext)
            .map(|(_, m)| *m)
            .unwrap_or_else(|| {
                if data[..data.len().min(8192)].contains(&0) {
                    "application/octet-stream"
                } else {
                    "text/plain"
                }
            });
        ctx.attach(&name, mime, &data)?;
        Ok(json!({"shown": name, "bytes": data.len(), "type": mime}))
    }

    fn reset(&self, ctx: &ToolCtx) -> Result<Value, ToolError> {
        self.workspace(ctx)?.reset()?;
        Ok(json!({"reset": true}))
    }
}

#[async_trait::async_trait]
impl Toolset for Shell {
    fn id(&self) -> &str {
        "shell"
    }
    fn title(&self) -> &str {
        &self.spec.title
    }
    fn description(&self) -> &str {
        &self.spec.description
    }
    fn builtin(&self) -> bool {
        true
    }
    fn settings_spec(&self) -> &[Value] {
        &self.spec.settings
    }
    fn functions(&self) -> &[FunctionSpec] {
        &self.spec.functions
    }

    fn status(&self, settings: &Settings) -> Option<Status> {
        let root = self.workspaces.check_root().map(|_| ());
        Some(self.env.status(settings, root, self.workspaces.root()))
    }

    fn timeout(&self, name: &str, settings: &Settings) -> Option<Duration> {
        // The sandbox has its own wall-clock limit; the call gets 15 s more to clean up.
        (name == "shell_run")
            .then(|| Duration::from_secs_f64((settings.num("timeout") + 15.0).max(1.0)))
    }

    async fn call(
        &self,
        name: &str,
        args: Map<String, Value>,
        ctx: &ToolCtx,
    ) -> Result<Value, ToolError> {
        match name {
            "shell_run" => self.run(args, ctx).await,
            "shell_write_file" => self.write_file(args, ctx),
            "shell_read_file" => self.read_file(args, ctx),
            "shell_show_file" => self.show_file(args, ctx),
            "shell_reset" => self.reset(ctx),
            other => Err(ToolError::runtime(format!(
                "the shell sandbox has no function {other}"
            ))),
        }
    }

    async fn forget(&self, chat_id: &str) {
        self.workspaces.forget(chat_id);
        self.locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(chat_id);
    }
}

#[cfg(test)]
mod tests;
