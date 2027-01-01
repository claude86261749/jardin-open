//! Code sessions: an agent (agy, Google's Antigravity CLI, or pi) in a sandbox of its own, in a
//! terminal you type into.
//!
//! Sessions belong to projects (a kept folder, the session's working folder) and run as an
//! account (an agy sign-in or a pi configuration). Each session has a folder
//! `<data>/code/sessions/<id>/`: `workspace/` (one clone per attached repository, its
//! instructions file), `state/` (the agent's own), `guard/` (agy's guard), `mounts.tsv`,
//! `gitconfig`, and `inputs.jsonl`, the ledger of every input written to its terminal.
//!
//! **Everything the agent receives through its terminal comes from you.** The only ways in are
//! [`Code::submit`] (keys and pastes from the terminal view), [`Code::send_message`] (the chat
//! view's Send) and [`Code::choose`] (a click on one of the agent's options), and each takes a
//! [`HumanInput`], which this crate can't make: only the server's UI WebSocket handler can.
//! Nothing here starts, resumes or prompts an agent on its own: no timer types into it, a
//! session runs until the agent exits, you stop it, or agy's guard stops it, and sessions that
//! were running when the server stopped stay stopped. What each session runs with (agy approving
//! its own actions, the trusted folder, its network) is declared in its summary, and what the
//! agent recorded receiving is checked against the ledger ([`jardin_provenance::reconcile`]).
//!
//! A running pi session has a socket of its own to this server ([`sock`]), mounted only in its
//! sandbox: where it asks for short-lived access tokens for the Google services it has on (Drive,
//! Jardin's tools; Colab, Google's MCP server; the sign-ins stay with the server), and exchanges
//! messages with the sessions you connected it to ([`peers`]).

pub mod accounts;
mod adapters;
pub mod alarms;
pub mod consts;
pub mod db;
pub mod fsx;
pub mod guard;
mod live;
pub mod opinions;
mod peers;
pub mod projects;
pub mod repos;
pub mod routes;
pub mod setup;
mod sock;
pub mod term;

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use jardin_agents::{AnyConversation, ConversationReader, agylog, termstate};
use jardin_core::config::ConfigSource;
use jardin_core::events::UiHub;
use jardin_core::{ApiError, ApiResult};
use jardin_provenance::{HumanInput, InputClass, Received};
use jardin_store::Db;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::accounts::{ACCOUNT_ID, Accounts, Kind};
use crate::db::{SessionRepo, SessionRow};
use crate::fsx::SafeDir;
use crate::opinions::SystemInstruction;
use crate::projects::Projects;
use crate::repos::Repos;
use crate::term::{Spawn, Term, Written};

pub use crate::term::arrow;

static CONV_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap()
});
/// What's never pasted: control characters (an ESC could end the paste early and send keys).
/// What a message (yours, or an alarm's) becomes in the agent's prompt: control characters
/// gone, pasted as a terminal pastes when the agent has bracketed paste on, a /command typed so
/// the agent's menu takes it. Enter follows (the writer's message job).
pub(crate) fn message_bytes(t: &Term, text: &str) -> ApiResult<Vec<u8>> {
    let raw = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = CONTROL.replace_all(&raw, "").trim_matches('\n').to_string();
    if text.trim().is_empty() {
        return Err(ApiError::bad_request("Nothing to send"));
    }
    if text.len() > 200_000 {
        return Err(ApiError::bad_request(format!(
            "That's too long to paste into {}",
            t.agent
        )));
    }
    let (paste, _) = t.modes();
    let command = text.starts_with('/') && !text.contains('\n');
    if text.contains('\n') && !paste {
        return Err(ApiError::bad_request(format!(
            "{} hasn't switched on bracketed paste, so a line break would send the message early: send it as one line, or use the terminal",
            t.agent
        )));
    }
    Ok(if command || !paste {
        text.into_bytes()
    } else {
        [b"\x1b[200~".as_slice(), text.as_bytes(), b"\x1b[201~"].concat()
    })
}

static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0b-\x1f\x7f]").unwrap());
static SID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{8}$").unwrap());

const AGY_LOGS: &str = "gemini/antigravity-cli/log";
const AGY_CONVS: &str = "gemini/antigravity-cli/conversations";

/// Where things are and what runs.
#[derive(Debug, Clone)]
pub struct CodeOptions {
    pub data: PathBuf,
    /// pi's extension that writes what pi is doing to a live file (agents/pi_live.ts).
    pub pi_live_ext: PathBuf,
    /// pi's extension with Google Drive's tools and Colab's MCP server, for sessions with them
    /// on (agents/pi_google.ts).
    pub pi_google_ext: PathBuf,
    /// pi's extension for connected sessions' messages, in every pi session
    /// (agents/pi_sessions.ts).
    pub pi_sessions_ext: PathBuf,
    /// pi's extension for Exa Lite web search, in every pi session (agents/pi_exa.ts).
    pub pi_exa_ext: PathBuf,
    /// pi's extension for background tools, 300s non-blocking limit, and one-shot agent timers
    /// (agents/pi_background.ts).
    pub pi_background_ext: PathBuf,
    /// agy's stdio MCP server & PreInvocation hook helper (agents/agy_jardin_mcp.py).
    pub agy_mcp: PathBuf,
    /// Where project folders may live. The first is the default; more come from JARDIN_PROJECT_ROOTS
    /// (colon-separated, e.g. a second disk on nixbox). Missing extra roots are shown as unavailable.
    pub project_roots: Vec<PathBuf>,
    /// The agy binary whose sha256 is checked against the guard's verified builds; the sandbox is
    /// told to run exactly it (JARDIN_AGY_BIN).
    pub agy_bin: Option<PathBuf>,
    pub pi_bin: Option<PathBuf>,
    /// The sandbox launchers (built by the Nix flake from sandbox/*.sh).
    pub agy_launcher: String,
    pub pi_launcher: String,
    /// TESTS ONLY: an agy binary taken as verified by its sha256 (a fake agy has no policy of
    /// its own; the guard then uses the newest). Always None outside tests.
    pub testing_trust_agy_sha256: Option<String>,
    /// The soonest an alarm may fire, in seconds (and repeat): a minute, but less in tests.
    pub alarm_min_every: f64,
}

impl CodeOptions {
    pub fn from_env(data: &Path) -> Self {
        let var = |k: &str, old: &str| {
            std::env::var_os(k)
                .or_else(|| std::env::var_os(old))
                .map(PathBuf::from)
                .filter(|p| !p.as_os_str().is_empty())
        };
        let mut project_roots = vec![data.join("projects")];
        if let Ok(extra) = std::env::var("JARDIN_PROJECT_ROOTS") {
            for p in extra.split(':').map(str::trim).filter(|p| !p.is_empty()) {
                let p = PathBuf::from(p);
                if !project_roots.contains(&p) {
                    project_roots.push(p);
                }
            }
        }
        Self {
            data: data.to_path_buf(),
            project_roots,
            pi_live_ext: var("JARDIN_PI_LIVE_EXT", "JARDIN_PI_LIVE_EXT")
                .unwrap_or_else(|| PathBuf::from("agents/pi_live.ts")),
            pi_google_ext: var("JARDIN_PI_GOOGLE_EXT", "JARDIN_PI_GOOGLE_EXT")
                .unwrap_or_else(|| PathBuf::from("agents/pi_google.ts")),
            pi_sessions_ext: var("JARDIN_PI_SESSIONS_EXT", "JARDIN_PI_SESSIONS_EXT")
                .unwrap_or_else(|| PathBuf::from("agents/pi_sessions.ts")),
            pi_exa_ext: var("JARDIN_PI_EXA_EXT", "JARDIN_PI_EXA_EXT")
                .unwrap_or_else(|| PathBuf::from("agents/pi_exa.ts")),
            pi_background_ext: var("JARDIN_PI_BACKGROUND_EXT", "JARDIN_PI_BACKGROUND_EXT")
                .unwrap_or_else(|| PathBuf::from("agents/pi_background.ts")),
            agy_mcp: var("JARDIN_AGY_MCP", "JARDIN_AGY_MCP")
                .unwrap_or_else(|| PathBuf::from("agents/agy_jardin_mcp.py")),
            agy_bin: var("JARDIN_AGY", "AS_PLUGIN_AGY").or_else(|| which::which("agy").ok()),
            pi_bin: var("JARDIN_PI", "AS_PLUGIN_PI").or_else(|| which::which("pi").ok()),
            agy_launcher: std::env::var("JARDIN_AGY_SANDBOX")
                .unwrap_or_else(|_| "jardin-agy-sandbox".into()),
            pi_launcher: std::env::var("JARDIN_PI_SANDBOX")
                .unwrap_or_else(|_| "jardin-pi-sandbox".into()),
            testing_trust_agy_sha256: None,
            alarm_min_every: 60.0,
        }
    }
}

/// Following agy's log: where we are in which file, and what it said so far.
#[derive(Debug, Default)]
pub struct LogFollow {
    path: Option<PathBuf>,
    pos: u64,
    pub log: Option<agylog::AgyLog>,
}

/// What a terminal client gets when it comes: the state, the scrollback, and the streams.
pub struct ClientFeed {
    pub state: Value,
    pub guard: Option<Value>,
    pub scrollback: Vec<u8>,
    pub output: tokio::sync::broadcast::Receiver<Arc<Vec<u8>>>,
    pub events: tokio::sync::broadcast::Receiver<Arc<Value>>,
    pub steps: Option<Value>,
}

#[derive(Default)]
struct Signin {
    aid: Option<String>,
    new: bool,
}

pub struct Code {
    db: Db,
    ui: UiHub,
    config: Arc<dyn ConfigSource>,
    git: Arc<dyn Repos>,
    opts: CodeOptions,
    root: PathBuf,
    sessions_dir: PathBuf,
    ca_dir: PathBuf,
    pub accounts: Accounts,
    pub projects: Projects,
    terms: Mutex<HashMap<String, Arc<Term>>>,
    signin: Mutex<Signin>,
    agy_check: Mutex<Option<Value>>,
    /// The Google sign-ins (the server links them; tests may not).
    google: std::sync::OnceLock<Arc<jardin_google::Google>>,
    /// The GitHub connection (the server links it; tests may not).
    github: std::sync::OnceLock<Arc<jardin_github::Github>>,
    /// The Jardin sockets of running sessions (sock.rs).
    sockets: Mutex<HashMap<String, sock::SessionSocket>>,
    /// Who waits for messages between connected sessions, and how often each was woken.
    peers: peers::Peers,
    me: Weak<Code>,
}

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::bad_request(e.to_string())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Code {
    pub fn new(
        db: Db,
        ui: UiHub,
        config: Arc<dyn ConfigSource>,
        git: Arc<dyn Repos>,
        opts: CodeOptions,
    ) -> anyhow::Result<Arc<Code>> {
        let root = opts.data.join("code");
        let sessions_dir = root.join("sessions");
        let accounts_dir = root.join("accounts");
        let ca_dir = root.join("guard-ca");
        let mut roots = opts.project_roots.clone();
        if roots.is_empty() {
            roots.push(opts.data.join("projects"));
        }
        let projects_dir = roots[0].clone();
        for d in [&sessions_dir, &accounts_dir, &ca_dir, &projects_dir] {
            std::fs::create_dir_all(d)?;
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        db::migrate(&db)?;
        let code = Arc::new_cyclic(|me| Code {
            accounts: Accounts::new(accounts_dir, db.clone(), config.clone()),
            projects: Projects::new(roots, db.clone()),
            db,
            ui,
            config,
            git,
            opts,
            root,
            sessions_dir,
            ca_dir,
            terms: Mutex::new(HashMap::new()),
            signin: Mutex::new(Signin::default()),
            agy_check: Mutex::new(None),
            google: std::sync::OnceLock::new(),
            github: std::sync::OnceLock::new(),
            sockets: Mutex::new(HashMap::new()),
            peers: peers::Peers::default(),
            me: me.clone(),
        });
        code.migrate_old_signin()?;
        // Pre-hash the agy binary off the request path so the first GET /api/code doesn't stall.
        if code.opts.agy_bin.as_ref().is_some_and(|p| p.is_file()) {
            let warm = code.clone();
            let _ = std::thread::Builder::new()
                .name("agy-hash".into())
                .spawn(move || {
                    let v = warm.agy();
                    warm.ui.send(json!({"type": "code_agy", "agy": v}));
                });
        }
        Ok(code)
    }

    /// The one sign-in from before accounts (code/account) becomes the first account.
    fn migrate_old_signin(&self) -> anyhow::Result<()> {
        let old = self.root.join("account");
        if !old.is_dir() {
            return Ok(());
        }
        if old
            .join("state/local/share/keyrings/login.keyring")
            .is_file()
            && self.accounts.ids().is_empty()
        {
            let aid = self.accounts.new_id();
            std::fs::rename(&old, self.accounts.dir.join(&aid))?;
            let mut meta = self.accounts.meta(&aid);
            meta.entry("created")
                .or_insert_with(|| jardin_core::time::now().into());
            self.accounts
                .save_meta(&aid, &meta)
                .map_err(|e| anyhow::anyhow!(e.detail))?;
            self.db.kv_set("code_default_account", &aid)?;
            self.db.exec(
                "update code_sessions set account=? where account is null",
                [&aid],
            )?;
            tracing::info!(account = %aid, "the agy sign-in is an account now");
        }
        Ok(())
    }

    fn arc(&self) -> Arc<Code> {
        self.me.upgrade().expect("Code lives in an Arc")
    }

    /// The Google sign-ins pi sessions with Drive or Colab on get their access tokens from.
    pub fn link_google(&self, google: Arc<jardin_google::Google>) {
        let _ = self.google.set(google);
    }

    fn google(&self) -> Option<&Arc<jardin_google::Google>> {
        self.google.get()
    }

    /// The GitHub connection code sessions push with and open pull requests through.
    pub fn link_github(&self, github: Arc<jardin_github::Github>) {
        let _ = self.github.set(github);
    }

    fn github(&self) -> Option<&Arc<jardin_github::Github>> {
        self.github.get()
    }

    /// Whether a new pi session starts with Drive, and with Colab, on (Settings › Accounts ›
    /// Google; never without a sign-in for it).
    pub fn google_defaults(&self) -> (bool, bool) {
        self.google()
            .map(|g| g.session_defaults())
            .unwrap_or((false, false))
    }

    /// Whether a service has a sign-in sessions can use.
    fn google_available(&self, service: jardin_google::Service) -> bool {
        self.google().is_some_and(|g| g.available(service))
    }

    /// The Google services a session has on (short-lived access tokens over its socket).
    fn google_services(&self, row: &SessionRow) -> Vec<jardin_google::Service> {
        let mut out = Vec::new();
        if row.drive {
            out.push(jardin_google::Service::Drive);
        }
        if row.colab && (row.agent == "pi" || self.google_available(jardin_google::Service::Colab)) {
            out.push(jardin_google::Service::Colab);
        }
        out
    }

    // ------------------------------------------------------------ what is there

    /// The agy this server would run, and whether the guard was checked against it.
    pub fn agy(&self) -> Value {
        if let Some(v) = lock(&self.agy_check).as_ref() {
            return v.clone();
        }
        let path = self.opts.agy_bin.clone().filter(|p| p.is_file());
        let sha = path.as_ref().and_then(|p| {
            use sha2::Digest;
            let mut f = std::fs::File::open(p).ok()?;
            let mut h = sha2::Sha256::new();
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = f.read(&mut buf).ok()?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Some(hex::encode(h.finalize()))
        });
        let trusted = sha.is_some() && sha == self.opts.testing_trust_agy_sha256;
        let version = sha
            .as_deref()
            .and_then(guard::verified_version)
            .or_else(|| trusted.then(|| "trusted for a test".to_string()));
        let v = json!({
            "path": path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "version": version, "verified": version.is_some(), "sha256": sha,
            "sandbox": which::which(&self.opts.agy_launcher).ok().map(|p| p.to_string_lossy().into_owned()),
        });
        *lock(&self.agy_check) = Some(v.clone());
        v
    }

    /// Non-blocking agy status for `overview()`: returns the verified result once the startup
    /// hash finishes, or a lightweight placeholder while it is still computing so `GET /api/code`
    /// never stalls cold page loads for seconds.
    fn agy_for_overview(&self) -> Value {
        if let Some(v) = lock(&self.agy_check).as_ref() {
            return v.clone();
        }
        let path = self.opts.agy_bin.clone().filter(|p| p.is_file());
        if path.is_none() {
            return self.agy();
        }
        json!({
            "path": path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "version": null, "verified": false, "checking": true, "sha256": null,
            "sandbox": which::which(&self.opts.agy_launcher).ok().map(|p| p.to_string_lossy().into_owned()),
        })
    }

    pub fn pi(&self) -> Value {
        json!({
            "path": self.opts.pi_bin.as_ref().filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "sandbox": which::which(&self.opts.pi_launcher).ok().map(|p| p.to_string_lossy().into_owned()),
            "extension": self.opts.pi_live_ext.to_string_lossy(),
        })
    }

    fn signin_aid(&self) -> Option<String> {
        lock(&self.signin).aid.clone()
    }

    fn term(&self, sid: &str) -> Option<Arc<Term>> {
        lock(&self.terms).get(sid).cloned()
    }

    fn is_running(&self, sid: &str) -> bool {
        self.term(sid).is_some_and(|t| t.running())
    }

    fn running_sessions(&self) -> usize {
        lock(&self.terms)
            .values()
            .filter(|t| t.sid != "account" && t.running())
            .count()
    }

    pub fn max_running(&self) -> usize {
        self.config
            .config()
            .get("code_max_running")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .unwrap_or(2) as usize
    }

    fn nix_daemon(&self) -> bool {
        self.config
            .config()
            .get("code_nix_daemon")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    /// Exa's API key for pi's Exa Lite search tool, stored with Jardin (Settings › Code), never
    /// shown back by the API. Kept out of session summaries and logs.
    const EXA_KEY: &'static str = "code_exa_api_key";

    pub fn exa_key(&self) -> Option<String> {
        self.db
            .kv_json(Self::EXA_KEY)
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_string))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn exa_configured(&self) -> bool {
        self.exa_key().is_some()
    }

    /// Sets or clears the Exa API key (an empty string clears it).
    pub fn set_exa_key(&self, key: &str) -> ApiResult<bool> {
        let key = key.trim();
        if key.is_empty() {
            self.db
                .exec("delete from kv where key=?", [Self::EXA_KEY])?;
            return Ok(false);
        }
        if key.len() > 512 || key.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(ApiError::bad_request(
                "That isn't an Exa API key: expected one line of text from dashboard.exa.ai/api-keys",
            ));
        }
        self.db.kv_set(Self::EXA_KEY, &key)?;
        Ok(true)
    }

    /// The global system instruction for code sessions (Settings › Code), stored with Jardin.
    /// It starts from [`opinions::OPINION_DEFAULTS`] and each opinion stays individually tracked:
    /// when a default changes, the setting reports the changed entries until the user dismisses
    /// them or appends them to their text.
    const SYSTEM_INSTRUCTION: &'static str = "code_system_instruction";

    fn system_instruction_state(&self) -> ApiResult<SystemInstruction> {
        if let Some(v) = self
            .db
            .kv_json(Self::SYSTEM_INSTRUCTION)
            .map_err(|e| ApiError::internal(e.to_string()))?
        {
            if let Ok(s) = serde_json::from_value::<SystemInstruction>(v) {
                if s.text.is_some() {
                    return Ok(s);
                }
            }
        }
        let s = SystemInstruction::fresh(opinions::OPINION_DEFAULTS);
        self.db
            .kv_set(Self::SYSTEM_INSTRUCTION, &s)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(s)
    }

    fn save_system_instruction_state(&self, s: &SystemInstruction) -> ApiResult<()> {
        self.db
            .kv_set(Self::SYSTEM_INSTRUCTION, s)
            .map_err(|e| ApiError::internal(e.to_string()))
    }

    pub fn system_instruction_text(&self) -> ApiResult<String> {
        Ok(self.system_instruction_state()?.text.unwrap_or_default())
    }

    pub fn system_instruction(&self) -> ApiResult<Value> {
        Ok(self
            .system_instruction_state()?
            .info(opinions::OPINION_DEFAULTS))
    }

    pub fn set_system_instruction(&self, text: &str) -> ApiResult<Value> {
        if text.chars().count() > opinions::SYSTEM_INSTRUCTION_MAX_CHARS {
            return Err(ApiError::bad_request(format!(
                "The system instruction is over {} characters",
                opinions::SYSTEM_INSTRUCTION_MAX_CHARS
            )));
        }
        let mut s = self.system_instruction_state()?;
        s.text = Some(text.to_string());
        self.save_system_instruction_state(&s)?;
        Ok(s.info(opinions::OPINION_DEFAULTS))
    }

    pub fn dismiss_system_instruction_changes(&self) -> ApiResult<Value> {
        let mut s = self.system_instruction_state()?;
        s.dismiss(opinions::OPINION_DEFAULTS);
        self.save_system_instruction_state(&s)?;
        Ok(s.info(opinions::OPINION_DEFAULTS))
    }

    pub fn append_system_instruction_changes(&self) -> ApiResult<Value> {
        let mut s = self.system_instruction_state()?;
        s.append_changed(opinions::OPINION_DEFAULTS);
        self.save_system_instruction_state(&s)?;
        Ok(s.info(opinions::OPINION_DEFAULTS))
    }

    pub fn overview(&self) -> Value {
        json!({
            "sessions": self.list(), "projects": self.projects(), "accounts": self.accounts_list(),
            "project_roots": self.projects.roots_info(),
            "exa_configured": self.exa_configured(),
            "default_account": self.accounts.default_account(Kind::Agy),
            "default_account_pi": self.accounts.default_account(Kind::Pi),
            "agy": self.agy_for_overview(), "pi": self.pi(),
            "colab_available": self.accounts.colab_file(None).is_file(),
            "running": self.running_sessions(), "max_running": self.max_running(),
        })
    }

    fn row(&self, sid: &str) -> ApiResult<SessionRow> {
        if !SID.is_match(sid) {
            return Err(ApiError::not_found("No such session"));
        }
        db::session(&self.db, sid)?.ok_or_else(|| ApiError::not_found("No such session"))
    }

    /// The session's own `/tmp` folder on this computer, mounted at `/tmp` in its sandbox. It is
    /// recreated for each run and removed when the session ends.
    fn reset_sandbox_tmp(&self, sid: &str) -> ApiResult<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        let folder = self.folder(sid)?;
        let root = SafeDir::open(&folder).map_err(bad)?;
        root.remove_tree("tmp").map_err(bad)?;
        let tmp = root.subdir("tmp", true).map_err(bad)?;
        tmp.subdir("runtime", true).map_err(bad)?;
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(
            tmp.path().join("runtime"),
            std::fs::Permissions::from_mode(0o700),
        )?;
        Ok(tmp.path().to_path_buf())
    }

    fn clear_sandbox_tmp(folder: &Path) {
        if let Ok(root) = SafeDir::open(folder) {
            let _ = root.remove_tree("tmp");
        }
    }

    /// A dropped file's name, safe to put in `/tmp`: one component, no control characters, capped.
    fn upload_name(raw: &str) -> String {
        let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
        let cleaned: String = base
            .chars()
            .filter(|c| !c.is_control() && *c != '\0')
            .collect();
        let name = cleaned.trim();
        let name = if name.is_empty() || name == "." || name == ".." {
            "file"
        } else {
            name
        };
        let name: String = name.chars().take(120).collect();
        if name.is_empty() { "file".into() } else { name }
    }

    fn suffixed_name(base: &str, n: u32) -> String {
        let path = Path::new(base);
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let stem = if ext.is_empty() {
            base
        } else {
            &base[..base.len().saturating_sub(ext.len())]
        };
        let stem = if stem.is_empty() { "file" } else { stem };
        format!("{stem}-{n}{ext}")
    }

    /// Uploads a file dropped on the message box into the running session's sandbox `/tmp`.
    /// Never overwrites: a taken name gets a `-1`, `-2`, ... suffix, and a symlink there is a
    /// taken name (the upload doesn't follow it).
    pub fn put_sandbox_file(&self, sid: &str, raw_name: &str, data: &[u8]) -> ApiResult<Value> {
        const MAX: usize = 256 << 20;
        if self.term(sid).filter(|t| t.running()).is_none() {
            return Err(ApiError::bad_request(
                "The session isn't running: start it before dropping files",
            ));
        }
        if data.is_empty() {
            return Err(ApiError::bad_request("Empty file"));
        }
        if data.len() > MAX {
            return Err(ApiError::bad_request(format!(
                "That file is over {} MB",
                MAX / 1024 / 1024
            )));
        }
        let folder = self.folder(sid)?;
        let tmp = SafeDir::open(&folder.join("tmp"))
            .map_err(|e| ApiError::bad_request(format!("The session's /tmp isn't ready: {e}")))?;
        let base = Self::upload_name(raw_name);
        let mut name = base.clone();
        let mut n = 1;
        while tmp.kind(&name).map_err(bad)?.is_some() {
            if n > 1000 {
                return Err(ApiError::bad_request(format!(
                    "Too many files named {base} in the sandbox's /tmp"
                )));
            }
            name = Self::suffixed_name(&base, n);
            n += 1;
        }
        tmp.write_atomic(&name, data).map_err(bad)?;
        Ok(json!({
            "name": name,
            "path": format!("/tmp/{name}"),
            "bytes": data.len(),
        }))
    }

    pub fn folder(&self, sid: &str) -> ApiResult<PathBuf> {
        if sid == "account" {
            return self
                .signin_aid()
                .map(|a| self.accounts.dir.join(a))
                .ok_or_else(|| ApiError::not_found("No such session"));
        }
        if !SID.is_match(sid) {
            return Err(ApiError::not_found("No such session"));
        }
        Ok(self.sessions_dir.join(sid))
    }

    fn cwd(&self, row: &SessionRow) -> PathBuf {
        match &row.project {
            Some(p) => self.projects.path(p),
            None => self.sessions_dir.join(&row.id).join("workspace"),
        }
    }

    pub fn summary(&self, sid: &str) -> ApiResult<Value> {
        let row = self.row(sid)?;
        let mut d = row.to_json();
        let t = self.term(sid).filter(|t| t.running());
        d.insert("running".into(), t.is_some().into());
        if let Some(t) = &t {
            d.insert("screen".into(), lock(&t.state).clone());
            d.insert(
                "unmatched_inputs".into(),
                (t.unmatched.load(Ordering::Relaxed) as i64)
                    .max(row.unmatched_inputs)
                    .into(),
            );
        }
        d.insert(
            "guard".into(),
            if row.agent == "agy" {
                self.guard_state(sid)
            } else {
                Value::Null
            },
        );
        d.insert(
            "colab_available".into(),
            (self.google_available(jardin_google::Service::Colab)
                || self
                    .accounts
                    .colab_file(row.account.as_deref())
                    .is_file())
            .into(),
        );
        // Google services: whether each has a sign-in now (Settings › Accounts › Google).
        d.insert(
            "google".into(),
            json!({
                "drive": self.google_available(jardin_google::Service::Drive),
                "colab": self.google_available(jardin_google::Service::Colab),
            }),
        );
        d.insert("exa_configured".into(), self.exa_configured().into());
        d.insert("skills_fixed".into(), row.ledger_since.is_some().into());
        let cwd = self.cwd(&row);
        d.insert("cwd".into(), cwd.to_string_lossy().into());
        let ports = row
            .account
            .as_deref()
            .map(|a| self.accounts.local_ports(a))
            .unwrap_or_default();
        let drive_access = self
            .google()
            .and_then(|g| g.drive_access())
            .map(|a| a.as_str());
        // Connected sessions (agy or pi): who, what waits between them, and whether messages still
        // wake this one.
        let links = self.peers_of(sid);
        d.insert("links".into(), json!(links));
        d.insert("wake_paused".into(), self.wake_paused(sid).into());
        let exa_on = row.agent == "pi" && row.exa && self.exa_configured();
        let sessions_on = row.sessions;
        let github_on = row.github;
        d.insert(
            "declared".into(),
            setup::declared(
                &row,
                &cwd,
                self.nix_daemon(),
                &ports,
                drive_access,
                &links,
                exa_on,
                sessions_on,
                github_on,
            ),
        );
        d.insert("alarms".into(), self.alarms_json(sid));
        if row.agent == "pi" {
            if let Some((jobs, timers)) = self.pi_background_state(sid) {
                d.insert("background_jobs".into(), jobs);
                d.insert("timers".into(), timers);
            }
        }
        Ok(Value::Object(d))
    }

    pub fn list(&self) -> Vec<Value> {
        db::session_ids(&self.db)
            .unwrap_or_default()
            .iter()
            .filter_map(|s| self.summary(s).ok())
            .collect()
    }

    pub fn guard_state(&self, sid: &str) -> Value {
        if let Some(t) = self.term(sid) {
            if let Ok(g) = t.guard.try_lock() {
                if let Some(g) = g.as_ref() {
                    return g.summary();
                }
            }
        }
        self.folder(sid)
            .ok()
            .and_then(|f| std::fs::read_to_string(f.join("guard/guard-state.json")).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null)
    }

    pub fn guard_log(&self, sid: &str, limit: usize) -> Vec<Value> {
        let Ok(folder) = self.folder(sid) else {
            return Vec::new();
        };
        let Ok(mut f) = std::fs::File::open(folder.join("guard/guard.jsonl")) else {
            return Vec::new();
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(400_000)));
        let mut text = String::new();
        let _ = f.take(400_000).read_to_string(&mut text);
        let lines: Vec<&str> = text.lines().skip(usize::from(len > 400_000)).collect();
        lines[lines.len().saturating_sub(limit)..]
            .iter()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    pub fn notify(&self, sid: &str) {
        match self.summary(sid) {
            Ok(s) => self.ui.send(json!({"type": "code", "session": s})),
            Err(_) => self.ui.send(json!({"type": "code_deleted", "id": sid})),
        }
    }

    pub fn notify_accounts(&self) {
        self.ui.send(
            json!({"type": "code_accounts", "accounts": self.accounts_list(),
                             "default_account": self.accounts.default_account(Kind::Agy),
                             "default_account_pi": self.accounts.default_account(Kind::Pi)}),
        );
    }

    pub fn notify_projects(&self) {
        self.ui
            .send(json!({"type": "code_projects", "projects": self.projects()}));
    }

    // ------------------------------------------------------------ accounts

    pub fn accounts_list(&self) -> Vec<Value> {
        self.accounts.list(self.signing_in().as_deref())
    }

    fn signing_in(&self) -> Option<String> {
        self.signin_aid().filter(|_| self.term("account").is_some())
    }

    pub fn import_account(
        &self,
        folder: &str,
        aid: Option<&str>,
        label: &str,
        kind: Option<&str>,
    ) -> ApiResult<Value> {
        let s = self.signing_in();
        if kind == Some("pi") {
            self.accounts.import_pi(folder, aid, label, s.as_deref())
        } else {
            self.accounts
                .import_signin(folder, aid, label, s.as_deref())
        }
    }

    pub fn update_account(&self, aid: &str, body: &Value) -> ApiResult<Value> {
        self.accounts.update(aid, body)
    }

    pub fn forget_account(&self, aid: &str) -> ApiResult<()> {
        self.accounts.forget(aid, self.signing_in().as_deref())
    }

    // ------------------------------------------------------------ projects

    pub fn projects(&self) -> Vec<Value> {
        self.projects.list(&|s| self.is_running(s))
    }

    pub fn project(&self, name: &str) -> ApiResult<Value> {
        let mut p = self.projects.get(name, &|s| self.is_running(s))?;
        p["files"] = json!(self.projects.files(name, 300)?);
        p["clones"] = json!(jardin_github::git::list_clones(&self.projects.path(name)));
        Ok(p)
    }

    /// Clones a GitHub repository into a project's folder, with the connected account. `repo` is
    /// `owner/repo` or a GitHub URL; `name` its folder there (empty: the repository's name).
    /// The connected GitHub token, refreshing an expired OAuth token. None when this server has
    /// no GitHub connection at all (tests without one).
    pub async fn github_token(&self) -> ApiResult<Option<String>> {
        match self.github() {
            Some(github) => Ok(Some(github.token().await?)),
            None => Ok(None),
        }
    }

    pub fn clone_project_repo(&self, project: &str, repo: &str, name: &str) -> ApiResult<Value> {
        let token = self.github().and_then(|g| g.token_opt());
        self.clone_project_repo_with_token(project, repo, name, token.as_deref())
    }

    pub fn clone_project_repo_with_token(
        &self,
        project: &str,
        repo: &str,
        name: &str,
        token: Option<&str>,
    ) -> ApiResult<Value> {
        self.projects.get(project, &|s| self.is_running(s))?;
        let _github = self
            .github()
            .ok_or_else(|| ApiError::bad_request("GitHub isn't available in this server"))?;
        let slug = jardin_github::git::parse_github(repo).ok_or_else(|| {
            ApiError::bad_request(
                "That isn't a GitHub repository: give owner/repo or https://github.com/owner/repo",
            )
        })?;
        let default_name = slug
            .split_once('/')
            .map(|(_, r)| r.to_string())
            .unwrap_or_default();
        let name = if name.trim().is_empty() {
            default_name
        } else {
            name.trim().to_string()
        };
        jardin_core::names::check_name("repository", &name)?;
        if projects::is_reserved(&name) {
            return Err(ApiError::bad_request(format!(
                "A repository named {name} can't go in a project folder (the session's GEMINI.md or AGENTS.md is there)"
            )));
        }
        let token = token.ok_or_else(|| {
            ApiError::bad_request("GitHub isn't connected: connect it in Jardin (Settings › Code › GitHub)")
        })?;
        let dir = self.projects.path(project);
        std::fs::create_dir_all(&dir)?;
        let dest = dir.join(&name);
        jardin_github::git::clone_from_github(&slug, &dest, token)?;
        let branch = jardin_github::git::current_branch(&dest).unwrap_or_else(|| "main".into());
        tracing::info!(project, repo = %slug, "cloned into the project folder");
        Ok(json!({
            "name": name,
            "slug": slug,
            "origin": jardin_github::git::github_url(&slug),
            "default": branch,
        }))
    }

    pub fn create_project(
        &self,
        name: &str,
        description: &str,
        repos: &[Value],
    ) -> ApiResult<Value> {
        self.create_project_at(name, description, repos, None)
    }

    /// A new project, in one of the configured `project_roots` (the first when `root` is None).
    pub fn create_project_at(
        &self,
        name: &str,
        description: &str,
        repos: &[Value],
        root: Option<&str>,
    ) -> ApiResult<Value> {
        self.projects.create(name, description, repos, root)?;
        self.projects.get(name.trim(), &|s| self.is_running(s))
    }

    pub fn update_project(
        &self,
        name: &str,
        description: Option<&str>,
        repos: Option<&[Value]>,
    ) -> ApiResult<Value> {
        self.projects.update(name, description, repos)?;
        self.projects.get(name, &|s| self.is_running(s))
    }

    pub fn delete_project(&self, name: &str, files: bool) -> ApiResult<()> {
        self.projects.delete(name, files, &|s| self.is_running(s))
    }

    pub fn project_files(&self, name: &str, path: &str, limit: usize) -> ApiResult<Value> {
        self.projects.list_dir(name, path, limit)
    }

    pub fn project_file(&self, name: &str, path: &str) -> ApiResult<(Vec<u8>, String)> {
        self.projects.preview(name, path)
    }

    pub fn project_download(&self, name: &str, path: &str) -> ApiResult<(std::fs::File, u64)> {
        self.projects.download(name, path)
    }

    // ------------------------------------------------------------ sessions

    fn skills_lib(&self) -> ApiResult<jardin_skills::Skills> {
        jardin_skills::Skills::new(self.opts.data.join("skills"))
            .map_err(|e| ApiError::internal(format!("the skills folder: {e}")))
    }

    /// Reads the chosen skill ids from Jardin's library as they are now (snapshots: id, name,
    /// description, text).
    fn snapshot_skills(&self, skills: &[Value]) -> ApiResult<Vec<Value>> {
        if skills.is_empty() {
            return Ok(Vec::new());
        }
        self.skills_lib()?.snapshot(skills).map_err(|e| match e {
            jardin_skills::SkillError::NotFound(id) => {
                ApiError::bad_request(format!("No such skill: {id}"))
            }
            other => ApiError::bad_request(other.to_string()),
        })
    }

    /// A new session. `colab`: agy's Colab access (its credential file), or for pi, Colab's MCP
    /// with access tokens from the server; `drive`: pi's Google Drive tools. The other Jardin
    /// features (Exa, connected sessions, GitHub) start on; skills: none. See [`Self::create_with`].
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        title: &str,
        repos: &[Value],
        colab: bool,
        drive: bool,
        project: Option<&str>,
        account: Option<&str>,
        agent: &str,
    ) -> ApiResult<Value> {
        self.create_with(
            title,
            repos,
            colab,
            drive,
            true,
            true,
            true,
            &[],
            project,
            account,
            agent,
        )
    }

    /// A new session with Jardin's features chosen: `exa` (pi's Exa search tool, when its key is
    /// set), `sessions` (pi: messages with connected sessions), `github` (either agent: push and
    /// `pr` over its socket) and `skills` (pi: ids from Jardin's skills, kept as a snapshot of
    /// their text from now on).
    #[allow(clippy::too_many_arguments)]
    pub fn create_with(
        &self,
        title: &str,
        repos: &[Value],
        colab: bool,
        drive: bool,
        exa: bool,
        sessions: bool,
        github: bool,
        skills: &[Value],
        project: Option<&str>,
        account: Option<&str>,
        agent: &str,
    ) -> ApiResult<Value> {
        let kind = Kind::parse(agent)?;
        let aid = account
            .map(str::to_string)
            .or_else(|| self.accounts.default_account(kind));
        let aid = match aid {
            Some(a) if self.accounts.account_dir(&a).is_ok() && self.accounts.present(&a) => a,
            _ => {
                return Err(ApiError::bad_request(if kind == Kind::Agy {
                    "Sign in to agy first (Settings › Accounts)"
                } else {
                    "Set up pi first: a pi account with a provider (Settings › Accounts)"
                }));
            }
        };
        if self.accounts.kind(Some(&aid)) != kind {
            return Err(ApiError::bad_request(format!(
                "That account is {}'s, not {agent}'s",
                self.accounts.kind(Some(&aid)).as_str()
            )));
        }
        let exa = exa && kind == Kind::Pi;
        if kind != Kind::Pi && !skills.is_empty() {
            return Err(ApiError::bad_request("Skills are for pi sessions"));
        }
        let skills = if kind == Kind::Pi {
            self.snapshot_skills(skills)?
        } else {
            Vec::new()
        };
        if drive && !self.google_available(jardin_google::Service::Drive) {
            return Err(ApiError::bad_request(
                "Google Drive has no Google sign-in yet (Settings › Accounts › Google)",
            ));
        }
        if colab
            && !self.google_available(jardin_google::Service::Colab)
            && (kind == Kind::Pi || !self.accounts.colab_file(Some(&aid)).is_file())
        {
            return Err(ApiError::bad_request(
                "Colab has no Google sign-in yet (Settings › Accounts › Google)",
            ));
        }
        let project = project
            .filter(|p| !p.is_empty())
            .ok_or_else(|| ApiError::bad_request("Choose the session's project"))?;
        if !self.projects.exists(project) {
            return Err(ApiError::bad_request(format!("No project {project:?}")));
        }
        let sid = loop {
            let s = jardin_core::ids::token_hex(4);
            if !self.sessions_dir.join(&s).exists() {
                break s;
            }
        };
        let folder = self.sessions_dir.join(&sid);
        std::fs::create_dir_all(folder.join("workspace"))?;
        std::fs::create_dir_all(folder.join("guard"))?;
        let sess = SafeDir::open(&folder).map_err(bad)?;
        let state = sess.subdir("state", true).map_err(bad)?;
        if kind == Kind::Agy {
            self.accounts
                .copy_identity(&aid, &state, Accounts::signin_files())?;
        } else {
            state.subdir("pi-sessions", true).map_err(bad)?;
            state.subdir("pi-live", true).map_err(bad)?;
        }
        let now = jardin_core::time::now();
        let t = title.trim();
        self.db.exec(
            "insert into code_sessions(id, title, title_auto, created, updated, repos, colab, drive, exa, sessions, github, skills, state, project, account, agent) \
             values(?,?,?,?,?,?,?,?,?,?,?,?, 'stopped', ?, ?, ?)",
            jardin_store::params![sid, if t.is_empty() { "New session" } else { t }, i64::from(t.is_empty()), now, now, "[]", i64::from(colab), i64::from(drive), i64::from(exa), i64::from(sessions), i64::from(github), serde_json::to_string(&skills)?, project, aid, agent],
        )?;
        let made = (|| -> ApiResult<()> {
            for r in repos {
                let s = |k| r.get(k).and_then(Value::as_str).unwrap_or("");
                self.attach_repo(&sid, s("name"), s("base"), s("branch"))?;
            }
            self.write_instructions(&sid)?;
            if kind == Kind::Agy {
                let row = self.row(&sid)?;
                setup::trust(&state, &self.cwd(&row))?;
            }
            Ok(())
        })();
        if let Err(e) = made {
            let _ = std::fs::remove_dir_all(&folder);
            let _ = self.db.exec("delete from code_sessions where id=?", [&sid]);
            return Err(e);
        }
        self.summary(&sid)
    }

    fn attach_repo(
        &self,
        sid: &str,
        name: &str,
        base: &str,
        branch: &str,
    ) -> ApiResult<SessionRepo> {
        let row = self.row(sid)?;
        if row.repos.iter().any(|r| r.name == name) {
            return Err(ApiError::bad_request(format!(
                "{name} is already in this session"
            )));
        }
        let project = row.project.as_deref().ok_or_else(|| {
            ApiError::bad_request(
                "Repositories come from a project's folder: this session isn't in a project",
            )
        })?;
        jardin_core::names::check_name("repository", name)?;
        if row.project.is_some() && projects::is_reserved(name) {
            return Err(ApiError::bad_request(format!(
                "A repository named {name} can't go in a project folder (the session's GEMINI.md or AGENTS.md is there)"
            )));
        }
        let project_dir = self.projects.path(project);
        let info = self.git.info(name, &project_dir)?;
        let base = base.trim();
        let base = if base.is_empty() {
            info.default_branch
        } else {
            base.to_string()
        };
        static UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9._-]+").unwrap());
        let short = UNSAFE
            .replace_all(branch, "-")
            .trim_matches(|c| c == '-' || c == '.')
            .to_string();
        let branch = format!(
            "session/{sid}/{}",
            if short.is_empty() { "work" } else { &short }
        );
        let dest = self.sessions_dir.join(sid).join("workspace").join(name);
        let cloned = self.git.clone_repo(
            name,
            &project_dir,
            &dest,
            &base,
            &branch,
            &format!("{} (session {sid})", row.agent),
            &format!("{}-{sid}@local", row.agent),
        )?;
        let entry = SessionRepo {
            name: name.to_string(),
            base,
            base_sha: cloned.base_sha,
            branch,
            slug: cloned.slug,
        };
        let mut repos = row.repos.clone();
        repos.push(entry.clone());
        db::set(
            &self.db,
            sid,
            &[("repos", serde_json::to_string(&repos)?.into())],
        )?;
        Ok(entry)
    }

    /// Another repository for the session. A running project session sees it in the project
    /// folder from its next start (its mounts are made when it starts).
    pub fn attach(&self, sid: &str, name: &str, base: &str, branch: &str) -> ApiResult<Value> {
        let e = self.attach_repo(sid, name, base, branch)?;
        self.write_instructions(sid)?;
        Ok(serde_json::to_value(e)?)
    }

    fn write_instructions(&self, sid: &str) -> ApiResult<()> {
        let row = self.row(sid)?;
        let global = self.system_instruction_text()?;
        let text = match &row.project {
            Some(p) => {
                let proj = self
                    .projects
                    .get(p, &|_| false)
                    .unwrap_or_else(|_| json!({"name": p, "description": ""}));
                let name = proj["name"].as_str().unwrap_or(p).to_string();
                let about = proj["description"].as_str().unwrap_or("").to_string();
                setup::instructions(&row, Some((&name, &about, &self.projects.path(p))), &global)
            }
            None => setup::instructions(&row, None, &global),
        };
        let ws = SafeDir::open(&self.sessions_dir.join(sid).join("workspace")).map_err(bad)?;
        ws.write_atomic(setup::instructions_file(&row.agent), text.as_bytes())
            .map_err(bad)
    }

    pub fn image(&self, sid: &str, path: &str) -> ApiResult<(Vec<u8>, &'static str)> {
        let row = self.row(sid)?;
        let ws = self.sessions_dir.join(sid).join("workspace");
        if !ws.is_dir() {
            return Err(ApiError::not_found("No such session"));
        }
        setup::image(&row, &self.cwd(&row), &ws, path)
    }

    /// A file linked from a reply, for download: a regular file in the session's working folder
    /// (or its own repository clone), opened without following symlinks.
    pub fn session_file(
        &self,
        sid: &str,
        path: &str,
    ) -> ApiResult<(std::fs::File, u64, String)> {
        let row = self.row(sid)?;
        let ws = self.sessions_dir.join(sid).join("workspace");
        if !ws.is_dir() {
            return Err(ApiError::not_found("No such session"));
        }
        setup::session_file(&row, &self.cwd(&row), &ws, path)
    }

    /// Changes a session's title, and what it has on (from its next start): agy's or pi's Colab,
    /// pi's Drive. Switching a Google service on needs a sign-in for it.
    pub fn update(
        &self,
        sid: &str,
        title: Option<&str>,
        colab: Option<bool>,
        drive: Option<bool>,
    ) -> ApiResult<Value> {
        self.update_with(sid, title, colab, drive, None, None, None, None)
    }

    /// Changes a session's title and Jardin features (all from its next start except a skill
    /// choice, which is fixed once the session has started). See [`Self::create_with`].
    #[allow(clippy::too_many_arguments)]
    pub fn update_with(
        &self,
        sid: &str,
        title: Option<&str>,
        colab: Option<bool>,
        drive: Option<bool>,
        exa: Option<bool>,
        sessions: Option<bool>,
        github: Option<bool>,
        skills: Option<&[Value]>,
    ) -> ApiResult<Value> {
        let row = self.row(sid)?;
        if drive == Some(true) && !self.google_available(jardin_google::Service::Drive) {
            return Err(ApiError::bad_request(
                "Google Drive has no Google sign-in yet (Settings › Accounts › Google)",
            ));
        }
        if colab == Some(true)
            && !self.google_available(jardin_google::Service::Colab)
            && (row.agent == "pi" || !self.accounts.colab_file(row.account.as_deref()).is_file())
        {
            return Err(ApiError::bad_request(
                "Colab has no Google sign-in yet (Settings › Accounts › Google)",
            ));
        }
        if row.agent != "pi" {
            if exa == Some(true) {
                return Err(ApiError::bad_request("Exa search is pi's"));
            }
            if skills.is_some_and(|s| !s.is_empty()) {
                return Err(ApiError::bad_request("Skills are for pi sessions"));
            }
        }
        let mut chosen_skills: Option<Vec<Value>> = None;
        if let Some(want) = skills {
            let snap = self.snapshot_skills(want)?;
            if snap != row.skills {
                if row.ledger_since.is_some() {
                    return Err(ApiError::bad_request(
                        "Skills are chosen when a session starts and stay fixed after that",
                    ));
                }
                chosen_skills = Some(snap);
            }
        }
        if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
            let t: String = t.chars().take(120).collect();
            db::set(
                &self.db,
                sid,
                &[("title", t.into()), ("title_auto", 0.into())],
            )?;
        }
        for (col, v) in [
            ("colab", colab),
            ("drive", drive),
            ("exa", exa),
            ("sessions", sessions),
            ("github", github),
        ] {
            if let Some(b) = v {
                db::set(&self.db, sid, &[(col, i64::from(b).into())])?;
            }
        }
        if let Some(snap) = chosen_skills {
            db::set(
                &self.db,
                sid,
                &[("skills", serde_json::to_string(&snap)?.into())],
            )?;
        }
        self.summary(sid)
    }

    /// A stopped session signs in as another account from its next start: an agy session's
    /// sign-in is replaced by a copy of that account's (its conversation, MCP servers and files
    /// stay); a pi session uses the other account's configuration.
    pub fn set_account(&self, sid: &str, aid: &str) -> ApiResult<Value> {
        let row = self.row(sid)?;
        if self.term(sid).is_some() {
            return Err(ApiError::bad_request(
                "Stop the session first: it changes accounts when it starts again",
            ));
        }
        if self.accounts.account_dir(aid).is_err() || !self.accounts.present(aid) {
            return Err(ApiError::bad_request(
                "That account isn't signed in (Settings › Accounts)",
            ));
        }
        let kind = self.accounts.kind(Some(aid));
        if kind.as_str() != row.agent {
            return Err(ApiError::bad_request(format!(
                "That account is {}'s; this session runs {}",
                kind.as_str(),
                row.agent
            )));
        }
        if row.account.as_deref() == Some(aid) {
            return self.summary(sid);
        }
        if kind == Kind::Agy {
            let state = SafeDir::open(&self.sessions_dir.join(sid))
                .and_then(|d| d.subdir("state", true))
                .map_err(bad)?;
            self.accounts
                .copy_identity(aid, &state, Accounts::identity_files())?;
        }
        db::set(&self.db, sid, &[("account", aid.into())])?;
        tracing::info!(
            session = sid,
            account = aid,
            "the session signs in as another account now"
        );
        self.summary(sid)
    }

    pub async fn delete(&self, sid: &str, files: bool) -> ApiResult<()> {
        self.row(sid)?;
        self.stop(sid, "deleted").await;
        self.db
            .exec("delete from code_sessions where id=?", [sid])?;
        alarms::forget_session(&self.db, sid)?;
        self.forget_links(sid);
        if files {
            if let Ok(root) = SafeDir::open(&self.sessions_dir) {
                let _ = root.remove_tree(sid);
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ running

    /// Starts a session's agent (or the sign-in terminal, `sid == "account"`). Only ever because
    /// you asked: a session never starts or resumes on its own.
    pub async fn start(&self, sid: &str, cols: u16, rows: u16) -> ApiResult<Value> {
        if self.term(sid).is_some() {
            return Ok(json!({"ok": true, "already": true}));
        }
        let (agent, row) = if sid == "account" {
            (
                self.accounts
                    .kind(self.signin_aid().as_deref())
                    .as_str()
                    .to_string(),
                None,
            )
        } else {
            let mut r = self.row(sid)?;
            // Sessions from before GitHub have repository rows without a slug. Resolve
            // it from their project clone before writing mounts or building the session's
            // GitHub grant, and save it so the next start and the UI use the same identity.
            if let Some(project) = &r.project {
                let dir = self.projects.path(project);
                let mut changed = false;
                if let Ok(root) = SafeDir::open(&dir) {
                    for repo in &mut r.repos {
                        if repo.slug.is_empty() {
                            let dest = dir.join(&repo.name);
                            if let Ok(clone) = root.subdir(&repo.name, false) {
                                if let Some(slug) = setup::clone_slug(&clone, &dest) {
                                    repo.slug = slug;
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                if changed {
                    db::set(
                        &self.db,
                        sid,
                        &[("repos", serde_json::to_string(&r.repos)?.into())],
                    )?;
                }
            }
            (r.agent.clone(), Some(r))
        };
        if sid != "account" && self.running_sessions() >= self.max_running() {
            return Err(ApiError::bad_request(format!(
                "{} sessions are running (Settings › Code allows {}); stop one first",
                self.running_sessions(),
                self.max_running()
            )));
        }
        let folder = self.folder(sid)?;
        std::fs::create_dir_all(folder.join("workspace"))?;
        let sandbox_tmp = if sid == "account" {
            None
        } else {
            Some(self.reset_sandbox_tmp(sid)?)
        };
        let cols = cols.clamp(40, 400);
        let rows = rows.clamp(10, 200);
        // JARDIN_GPUQ: where a machine's GPU queue is offered (nixbox): the sandboxes then get its socket and
        // its command, and an agent queues GPU jobs with `gpuq run -- COMMAND`.
        let mut env: Vec<(String, String)> = ["PATH", "LANG", "LC_ALL", "TZ", "JARDIN_GPUQ"]
            .iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
            .collect();
        env.push(("TERM".into(), "xterm-256color".into()));
        if let Some(tmp) = &sandbox_tmp {
            env.push(("JARDIN_TMP_DIR".into(), tmp.to_string_lossy().into_owned()));
        }
        env.push(("AGY_SESSION".into(), folder.to_string_lossy().into()));
        env.push(("AGY_SESSION_ID".into(), sid.into()));
        env.push((
            "JARDIN_NIX_DAEMON".into(),
            if self.nix_daemon() { "1" } else { "0" }.into(),
        ));
        let mut args: Vec<String> = Vec::new();
        let account = if sid == "account" {
            self.signin_aid()
        } else {
            row.as_ref().and_then(|r| r.account.clone())
        };

        let mut guard = None;
        let mut socket = None;
        let program;
        if agent == "pi" {
            let p = self.pi();
            if p["path"].as_str().unwrap_or("").is_empty() || p["sandbox"].is_null() {
                return Err(ApiError::bad_request(
                    "pi or its sandbox (jardin-pi-sandbox) isn't installed here (run the server with nix run .#server)",
                ));
            }
            program = p["sandbox"].as_str().unwrap_or_default().to_string();
            let aid = account.clone().filter(|a| ACCOUNT_ID.is_match(a) && self.accounts.kind(Some(a)) == Kind::Pi).ok_or_else(|| {
                ApiError::bad_request("The session has no pi account any more: choose one for it (Settings › Accounts has them)")
            })?;
            if let Some(row) = &row {
                if let Some(c) = &row.conversation {
                    if self.conv_path(row, Some(c)).is_some() {
                        args = vec!["--session".into(), c.clone()];
                    }
                }
                self.write_instructions(sid)?;
                env.extend(self.write_mounts(row)?);
                // Jardin's skills chosen for this session: written from its snapshot as
                // SKILL.md files, mounted read-only at /run/jardin/skills, loaded with --skill.
                let sdir = folder.join("skills");
                let ids = jardin_skills::write_snapshots(&sdir, &row.skills).map_err(|e| {
                    ApiError::internal(format!("writing the session's skills: {e}"))
                })?;
                for id in ids {
                    args.push("--skill".into());
                    args.push(format!("/run/jardin/skills/{id}/SKILL.md"));
                }
            } else {
                args = vec!["--no-session".into()];
            }
            let sess = SafeDir::open(&folder).map_err(bad)?;
            let st = sess.subdir("state", true).map_err(bad)?;
            st.subdir("pi-sessions", true).map_err(bad)?;
            st.subdir("etc", true).map_err(bad)?; // the sandbox's /etc files (pi-sandbox.sh)
            st.subdir("pi-live", true)
                .map_err(bad)?
                .remove_file(jardin_agents::piconv::LIVE)
                .map_err(bad)?;
            let ports = self.accounts.local_ports(&aid);
            env.push(("PI_SESSION".into(), folder.to_string_lossy().into()));
            env.push((
                "PI_AGENT_DIR".into(),
                self.accounts.pi_dir(&aid)?.to_string_lossy().into(),
            ));
            env.push((
                "PI_LIVE_EXT".into(),
                self.opts.pi_live_ext.to_string_lossy().into(),
            ));
            if self.opts.pi_background_ext.is_file() {
                env.push((
                    "PI_BACKGROUND_EXT".into(),
                    self.opts.pi_background_ext.to_string_lossy().into(),
                ));
            }
            env.push((
                "JARDIN_PI_PORTS".into(),
                ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ));
            if let Some(pi) = &self.opts.pi_bin {
                env.push(("JARDIN_PI_BIN".into(), pi.to_string_lossy().into()));
            }
            if let Some(row) = &row {
                let (s, vars) = self.open_socket(row, &folder, "pi").await?;
                env.extend(vars);
                socket = Some(s);
            }
        } else {
            let a = self.agy();
            let path = a["path"].as_str().unwrap_or("");
            if path.is_empty() {
                return Err(ApiError::bad_request(
                    "agy isn't installed here (run the server with nix run .#server)",
                ));
            }
            if a["verified"] != true {
                let sha = a["sha256"]
                    .as_str()
                    .map(|s| s[..12.min(s.len())].to_string())
                    .unwrap_or_default();
                return Err(ApiError::bad_request(format!(
                    "This agy ({path}) isn't the build the telemetry guard was checked against (sha256 {sha}…): refusing to run it"
                )));
            }
            program = a["sandbox"]
                .as_str()
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "The code sandbox (jardin-agy-sandbox) isn't installed (nix run .#server)",
                    )
                })?
                .to_string();
            env.push(("JARDIN_AGY_BIN".into(), path.into()));
            let sess = SafeDir::open(&folder).map_err(bad)?;
            let state = sess.subdir("state", true).map_err(bad)?;
            let mut colab = false;
            let mut drive = false;
            if let Some(row) = &row {
                if state
                    .kind("local/share/keyrings/login.keyring")
                    .map_err(bad)?
                    .is_none()
                {
                    // No sign-in of its own (it was forgotten in the folder): its account's.
                    match &row.account {
                        Some(a)
                            if self.accounts.account_dir(a).is_ok() && self.accounts.present(a) =>
                        {
                            self.accounts
                                .copy_identity(a, &state, Accounts::identity_files())?;
                        }
                        _ => {
                            return Err(ApiError::bad_request(
                                "The session isn't signed in to agy: choose an account for it (Settings › Accounts has them)",
                            ));
                        }
                    }
                }
                colab = row.colab;
                drive = row.drive;
                let colab_via_google =
                    colab && self.google_available(jardin_google::Service::Colab);
                // agy never stops to ask for a permission: the session's sandbox and guard are
                // the boundary, not agy's prompts (declared in the session's summary).
                args.push(consts::SKIP_PERMISSIONS.into());
                if let Some(c) = &row.conversation {
                    args.push("--conversation".into());
                    args.push(c.clone());
                }
                self.write_instructions(sid)?;
                env.extend(self.write_mounts(row)?);
                setup::trust(&state, &self.cwd(row))?;
                let ws = sess.subdir("workspace", true).map_err(bad)?;
                setup::agy_mcp_and_hooks(&state, &ws, colab, colab_via_google, drive, row.sessions)?;
                if colab
                    && !colab_via_google
                    && self.accounts.colab_file(row.account.as_deref()).is_file()
                {
                    env.push((
                        "AGY_COLAB_CREDS".into(),
                        self.accounts
                            .colab_file(row.account.as_deref())
                            .to_string_lossy()
                            .into(),
                    ));
                }
                let (s, vars) = self.open_socket(row, &folder, "agy").await?;
                env.extend(vars);
                socket = Some(s);
            }
            let g = guard::GuardSession::start(
                &folder,
                &self.ca_dir,
                colab,
                drive,
                sid == "account",
                a["sha256"].as_str(),
            )
            .await
            .map_err(|e| ApiError::bad_request(format!("The guard didn't start: {e:#}")))?;
            env.push((
                "AGY_GUARD_SOCK".into(),
                folder.join("guard/guard.sock").to_string_lossy().into(),
            ));
            env.push(("AGY_GUARD_CA".into(), g.ca_cert().to_string_lossy().into()));
            guard = Some(g);
        }
        let how = Spawn {
            program,
            args,
            env,
            cwd: folder.clone(),
            cols,
            rows,
        };
        let t = match Term::spawn(sid, &folder, &agent, account, how) {
            Ok(t) => t,
            Err(e) => {
                if let Some(g) = guard {
                    g.stop().await;
                }
                if let Some(s) = socket {
                    s.stop().await;
                }
                return Err(ApiError::bad_request(format!(
                    "The session didn't start: {e:#}"
                )));
            }
        };
        *t.guard.lock().await = guard;
        if let Some(s) = socket {
            lock(&self.sockets).insert(sid.to_string(), s);
        }
        lock(&self.terms).insert(sid.to_string(), t.clone());
        if let Some(row) = &row {
            if row.ledger_since.is_none() {
                db::set(&self.db, sid, &[("ledger_since", t.started.into())])?;
            }
            db::set(
                &self.db,
                sid,
                &[
                    ("state", "running".into()),
                    ("detail", Value::Null),
                    ("exit_code", Value::Null),
                    ("last_active", t.started.into()),
                ],
            )?;
            self.notify(sid);
        }
        let task = tokio::spawn(self.arc().watch(t.clone()));
        *lock(&t.watch) = Some(task);
        Ok(json!({"ok": true}))
    }

    /// The session's Jardin socket (sock.rs), and what its sandbox is told about it (both
    /// sandbox scripts mount it): for pi, its extensions load on it — messages with the sessions
    /// you connected it to, and access tokens for the Google services it has on (each needing a
    /// sign-in now: a session with one on doesn't start without it) — and Exa's key; for either
    /// agent, the GitHub routes: the push credential for the session's own repositories, and
    /// `pr` opening, listing and (only when you asked) merging its pull requests.
    async fn open_socket(
        &self,
        row: &SessionRow,
        folder: &Path,
        agent: &str,
    ) -> ApiResult<(sock::SessionSocket, Vec<(String, String)>)> {
        use jardin_google::Service;
        let mut app = axum::Router::new();
        let mut env = Vec::new();
        if row.sessions {
            app = app.merge(peers::routes(self.me.clone(), &row.id));
        }
        let services = self.google_services(row);
        if !services.is_empty() {
            let google = self.google().ok_or_else(|| {
                ApiError::bad_request("Google Drive and Colab aren't available in this server")
            })?;
            for s in &services {
                if !google.available(*s) {
                    return Err(ApiError::bad_request(format!(
                        "{} is on for this session, but has no Google sign-in: add one in Settings › Accounts › Google, or switch it off for the session",
                        s.name()
                    )));
                }
            }
            app = app.merge(jardin_google::token_routes(
                google.clone(),
                jardin_google::Grant {
                    session: row.id.clone(),
                    services: services.clone(),
                },
                &folder.join("google.jsonl"),
            ));
            let names: Vec<&str> = services.iter().map(|s| s.as_str()).collect();
            env.push(("JARDIN_GOOGLE".into(), names.join(",")));
            if services.contains(&Service::Drive) {
                let access = google.drive_access().map(|a| a.as_str()).unwrap_or("");
                env.push(("JARDIN_GOOGLE_DRIVE_ACCESS".into(), access.into()));
            }
        }
        if agent == "pi" {
            app = app.merge(live::routes(self.me.clone(), &row.id));
            if !services.is_empty() {
                if !self.opts.pi_google_ext.is_file() {
                    return Err(ApiError::bad_request(format!(
                        "pi's Google extension isn't at {} (run the server with nix run .#serve)",
                        self.opts.pi_google_ext.display()
                    )));
                }
                env.push((
                    "PI_GOOGLE_EXT".into(),
                    self.opts.pi_google_ext.to_string_lossy().into_owned(),
                ));
            }
            if row.sessions {
                if !self.opts.pi_sessions_ext.is_file() {
                    return Err(ApiError::bad_request(format!(
                        "pi's extension for connected sessions isn't at {} (run the server with nix run .#serve)",
                        self.opts.pi_sessions_ext.display()
                    )));
                }
                env.push((
                    "PI_SESSIONS_EXT".into(),
                    self.opts.pi_sessions_ext.to_string_lossy().into_owned(),
                ));
            }
            if row.exa && self.exa_configured() {
                if !self.opts.pi_exa_ext.is_file() {
                    return Err(ApiError::bad_request(format!(
                        "pi's Exa extension isn't at {} (run the server with nix run .#serve)",
                        self.opts.pi_exa_ext.display()
                    )));
                }
                env.push((
                    "PI_EXA_EXT".into(),
                    self.opts.pi_exa_ext.to_string_lossy().into_owned(),
                ));
                if let Some(key) = self.exa_key() {
                    env.push(("EXA_API_KEY".into(), key));
                }
            }
        } else if row.sessions || !services.is_empty() {
            if !self.opts.agy_mcp.is_file() {
                return Err(ApiError::bad_request(format!(
                    "agy's Jardin MCP helper isn't at {} (run the server with nix run .#serve)",
                    self.opts.agy_mcp.display()
                )));
            }
            env.push((
                "JARDIN_AGY_MCP".into(),
                self.opts.agy_mcp.to_string_lossy().into_owned(),
            ));
        }
        if row.github {
            if let Some(github) = self.github() {
                let grant = jardin_github::SessionGrant {
                    session: row.id.clone(),
                    repos: row
                        .repos
                        .iter()
                        .filter(|r| !r.slug.is_empty())
                        .map(|r| jardin_github::RepoGrant {
                            name: r.name.clone(),
                            slug: r.slug.clone(),
                            base: r.base.clone(),
                            branch: r.branch.clone(),
                        })
                        .collect(),
                };
                app = app.merge(jardin_github::session_routes(github.clone(), grant));
            }
            // Git in the sandbox sees only this file as its global configuration: the credential
            // helper that asks this socket for a push credential (no token is ever in the sandbox).
            let gitconfig = folder.join("gitconfig");
            std::fs::write(
                &gitconfig,
                "[credential]\n\thelper = jardin\n[credential \"https://github.com\"]\n\tuseHttpPath = true\n",
            )?;
            env.push((
                "JARDIN_GITCONFIG".into(),
                gitconfig.to_string_lossy().into_owned(),
            ));
        }
        // A socket left from before (the session can't be running) goes first.
        let old = lock(&self.sockets).remove(&row.id);
        if let Some(s) = old {
            s.stop().await;
        }
        let path = folder.join("jardin.sock");
        let s = sock::SessionSocket::start(&path, app).map_err(|e| {
            ApiError::bad_request(format!("The session's Jardin socket didn't open: {e:#}"))
        })?;
        env.push(("JARDIN_SOCK".into(), path.to_string_lossy().into_owned()));
        Ok((s, env))
    }

    fn write_mounts(&self, row: &SessionRow) -> ApiResult<Vec<(String, String)>> {
        let folder = self.sessions_dir.join(&row.id);
        let _ = std::fs::remove_file(folder.join("shared.tsv")); // shared folders, before projects
        let Some(project) = &row.project else {
            let _ = std::fs::remove_file(folder.join("mounts.tsv"));
            return Ok(Vec::new());
        };
        let p = self.projects.path(project);
        let mounts = setup::mounts(row, &p, &folder.join("workspace"))?;
        let text: String = mounts
            .iter()
            .map(|(m, a, b)| format!("{m}\t{a}\t{b}\n"))
            .collect();
        std::fs::write(folder.join("mounts.tsv"), text)?;
        Ok(vec![("AGY_CWD".into(), p.to_string_lossy().into())])
    }

    /// agy in a terminal, in its sandbox, to sign in an account (agy), or set one up (pi: /login,
    /// /model): a new one, or one again.
    pub async fn start_signin(
        &self,
        aid: Option<&str>,
        cols: u16,
        rows: u16,
        kind: &str,
    ) -> ApiResult<String> {
        if self.term("account").is_some() {
            if self.signin_aid().as_deref() == aid && aid.is_some() {
                return Ok(aid.unwrap_or_default().to_string());
            }
            return Err(ApiError::bad_request(
                "A sign-in terminal is already open: finish it (Done) first",
            ));
        }
        let new = aid.is_none();
        let aid = match aid {
            Some(a) => a.to_string(),
            None => self.accounts.new_account("", Kind::parse(kind)?)?,
        };
        self.accounts.account_dir(&aid)?;
        *lock(&self.signin) = Signin {
            aid: Some(aid.clone()),
            new,
        };
        if let Err(e) = self.start("account", cols, rows).await {
            if new && !self.accounts.present(&aid) {
                let _ = SafeDir::open(&self.accounts.dir).and_then(|d| d.remove_tree(&aid));
            }
            *lock(&self.signin) = Signin::default();
            return Err(e);
        }
        Ok(aid)
    }

    pub fn signin_account(&self) -> Option<String> {
        self.signin_aid()
    }

    /// The model selected in the pi account's setup terminal, if the user changed it there.
    pub fn signin_pi_model(&self) -> Option<String> {
        let aid = self.signin_aid()?;
        if self.accounts.kind(Some(&aid)) != Kind::Pi {
            return None;
        }
        let folder = self.accounts.account_dir(&aid).ok()?;
        let live = SafeDir::open(&folder)
            .and_then(|d| d.subdir("state/pi-live", false))
            .ok()
            .and_then(|d| d.read(jardin_agents::piconv::LIVE, 8 << 20).ok().flatten())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())?;
        if live.get("modelSelected").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        live.get("model")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    /// Stops a session's agent: SIGTERM to its process group, SIGKILL after 5 s.
    pub async fn stop(&self, sid: &str, reason: &str) {
        let Some(t) = self.term(sid) else { return };
        t.stopping.store(true, Ordering::SeqCst);
        {
            let mut r = lock(&t.reason);
            if r.is_none() {
                *r = Some(reason.to_string());
            }
        }
        if t.running() {
            t.signal(rustix::process::Signal::TERM);
            if !t.wait_exit(Duration::from_secs(5)).await {
                t.signal(rustix::process::Signal::KILL);
                t.kill_cgroup();
                t.wait_exit(Duration::from_secs(5)).await;
            }
        }
        self.ended(&t).await;
    }

    pub async fn shutdown(&self) {
        let sids: Vec<String> = lock(&self.terms).keys().cloned().collect();
        for s in sids {
            self.stop(&s, "The server stopped").await;
        }
    }

    async fn ended(&self, t: &Arc<Term>) {
        {
            let mut terms = lock(&self.terms);
            if !terms.get(&t.sid).is_some_and(|x| Arc::ptr_eq(x, t)) {
                return;
            }
            terms.remove(&t.sid);
        }
        let code = t.exited().flatten();
        if t.sid != "account" {
            if t.agent == "agy" {
                guarded(&t.sid, "log", || self.read_log(t));
            }
            guarded(&t.sid, "inputs", || self.reconcile(t));
        }
        if let Some(g) = t.guard.lock().await.take() {
            // Keep its last state for the session's shield.
            let _ = std::fs::write(
                t.folder.join("guard/guard-state.json"),
                g.summary().to_string(),
            );
            g.stop().await;
        }
        // Its Jardin socket closes: no more access tokens or messages for it.
        let socket = lock(&self.sockets).remove(&t.sid);
        if let Some(s) = socket {
            s.stop().await;
        }
        if let Some(w) = lock(&t.watch).take() {
            if tokio::task::try_id() != Some(w.id()) {
                w.abort();
            }
        }
        let oom_killed = t.finish_cgroup();
        if oom_killed {
            tracing::warn!(session = %t.sid, agent = %t.agent, "session sandbox was OOM-killed");
        }
        let reason = lock(&t.reason).clone().unwrap_or_else(|| {
            if oom_killed {
                format!("{} killed (out of memory)", t.agent)
            } else {
                match code {
                    Some(0) => format!("{} ended", t.agent),
                    c => format!(
                        "{} ended (exit code {})",
                        t.agent,
                        c.map(|c| c.to_string()).unwrap_or_else(|| "none".into())
                    ),
                }
            }
        });
        t.tell(json!({"type": "exit", "code": code, "reason": reason}));
        if t.sid != "account" {
            Self::clear_sandbox_tmp(&t.folder);
            if let Ok(row) = self.row(&t.sid) {
                if let Some(p) = &row.project {
                    let mut used = Vec::new();
                    let mut others = false;
                    for o in lock(&self.terms).values() {
                        if let Ok(or) = self.row(&o.sid) {
                            if or.project == row.project {
                                others = true;
                                used.extend(or.repos.iter().map(|r| r.name.clone()));
                            }
                        }
                    }
                    setup::tidy_project(&row, &self.projects.path(p), &used, others);
                }
            }
            let _ = db::set(
                &self.db,
                &t.sid,
                &[
                    ("state", "stopped".into()),
                    ("detail", reason.into()),
                    ("exit_code", code.into()),
                ],
            );
            self.notify(&t.sid);
        } else {
            let s = std::mem::take(&mut *lock(&self.signin));
            if let Some(aid) = s.aid {
                if s.new && self.accounts.account_dir(&aid).is_ok() && !self.accounts.present(&aid)
                {
                    let _ = SafeDir::open(&self.accounts.dir).and_then(|d| d.remove_tree(&aid));
                }
            }
            self.notify_accounts();
        }
    }

    /// Watches a running session: its exit, agy's guard, its screen or pi's live file, its log,
    /// its conversation, and whether everything it received was sent by you. It never writes to
    /// the agent.
    async fn watch(self: Arc<Self>, t: Arc<Term>) {
        let mut tick: u64 = 0;
        let mut last_state = Value::Null;
        let mut last_guard = Value::Null;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            tick += 1;
            if !t.running() {
                self.ended(&t).await;
                return;
            }
            let st = guarded(&t.sid, "screen", || {
                if t.agent == "pi" {
                    self.pi_state(&t)
                } else {
                    serde_json::to_value(termstate::read(&t.lines())).unwrap_or(Value::Null)
                }
            });
            *lock(&t.state) = st.clone();
            let mut g = Value::Null;
            if t.agent == "agy" {
                if let Some(gs) = t.guard.lock().await.as_ref() {
                    g = gs.summary();
                }
                let aid = if t.sid == "account" {
                    self.signin_aid()
                } else {
                    t.account.clone()
                };
                if self.accounts.note_telemetry(
                    aid.as_deref(),
                    g["telemetry_ok"] == true,
                    g["telemetry_on"] == true,
                    g["violation"].as_str(),
                ) {
                    self.notify_accounts();
                }
                if let Some(v) = g["violation"].as_str() {
                    *lock(&t.reason) = Some(format!("Stopped by the guard: {v}"));
                    let me = self.clone();
                    let sid = t.sid.clone();
                    tokio::spawn(async move { me.stop(&sid, "Stopped by the guard").await });
                    return;
                }
            }
            if t.sid == "account" {
                if st != last_state {
                    last_state = st.clone();
                    t.tell(json!({"type": "state", "state": st}));
                }
                let now = json!([g["telemetry_ok"], g["telemetry_on"], g["checked_at"]]);
                if t.agent == "agy" && now != last_guard {
                    last_guard = now;
                    t.tell(json!({"type": "guard", "guard": g}));
                }
                continue;
            }
            if t.agent == "agy" && tick % 3 == 0 {
                guarded(&t.sid, "log", || self.read_log(&t));
            }
            if t.agent == "pi" {
                guarded(&t.sid, "pi", || self.follow_pi(&t, &st));
            }
            if t.clients.load(Ordering::Relaxed) > 0 {
                guarded(&t.sid, "chat", || self.push_steps(&t, false));
            } else if t.agent == "pi" {
                guarded(&t.sid, "chat", || self.poll_steps(&t)); // read on, for the title
            }
            if t.agent == "pi" {
                guarded(&t.sid, "title", || self.pi_title(&t));
            }
            if tick % 5 == 0 {
                guarded(&t.sid, "inputs", || self.reconcile(&t));
            }
            self.alarms_tick(&t).await;
            if t.agent == "agy" {
                self.deliver_agy_peers(&t).await;
            }
            let guard_now = json!([g["telemetry_ok"], g["violation"]]);
            if st != last_state || guard_now != last_guard {
                last_state = st.clone();
                last_guard = guard_now;
                let _ = db::set(
                    &self.db,
                    &t.sid,
                    &[("last_active", jardin_core::time::now().into())],
                );
                self.notify(&t.sid);
                t.tell(json!({"type": "state", "state": st}));
            }
        }
    }

    /// A push from pi's extension (`agents/pi_live.ts`): it just wrote its live file. Read it,
    /// update the session state and push the new steps to the chat view now, without polling.
    pub(crate) fn live_ping(&self, sid: &str) -> ApiResult<()> {
        let t = self
            .term(sid)
            .filter(|t| t.running())
            .ok_or_else(|| ApiError::bad_request("The session isn't running"))?;
        let st = self.pi_state(&t);
        *lock(&t.state) = st.clone();
        if t.sid == "account" {
            return Ok(());
        }
        guarded(&t.sid, "pi", || self.follow_pi(&t, &st));
        guarded(&t.sid, "chat", || self.push_steps(&t, false));
        guarded(&t.sid, "title", || self.pi_title(&t));
        t.tell(json!({"type": "state", "state": st}));
        Ok(())
    }

    /// Persisted background jobs and one-shot agent timers for a pi session
    /// (`state/pi-live/background.json`), readable whether the session is running or stopped.
    fn pi_background_state(&self, sid: &str) -> Option<(Value, Value)> {
        let folder = self.folder(sid).ok()?;
        let data = SafeDir::open(&folder)
            .and_then(|d| d.subdir("state/pi-live", false))
            .ok()
            .and_then(|d| d.read("background.json", 32 << 20).ok().flatten())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())?;
        let jobs = data
            .get("jobs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let timers = data
            .get("timers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let clip = |s: &str, max: usize| -> String {
            if s.chars().count() > max {
                let mut out: String = s.chars().take(max).collect();
                out.push('…');
                out
            } else {
                s.to_string()
            }
        };
        let jobs_summary: Vec<Value> = jobs
            .into_iter()
            .map(|j| {
                let out = j
                    .get("output")
                    .and_then(Value::as_str)
                    .map(|s| clip(s, 2000));
                json!({
                    "id": j.get("id").cloned().unwrap_or(Value::Null),
                    "tool": j.get("tool").cloned().unwrap_or(Value::Null),
                    "label": j.get("label").cloned().unwrap_or(Value::Null),
                    "args": j.get("argsSummary").or_else(|| j.get("args")).cloned().unwrap_or(Value::Null),
                    "status": j.get("status").cloned().unwrap_or(Value::Null),
                    "promoted": j.get("promoted").cloned().unwrap_or(Value::Bool(false)),
                    "startedAt": j.get("startedAt").cloned().unwrap_or(Value::Null),
                    "finishedAt": j.get("finishedAt").cloned().unwrap_or(Value::Null),
                    "error": j.get("error").cloned().unwrap_or(Value::Null),
                    "outputFile": j.get("outputFile").cloned().unwrap_or(Value::Null),
                    "output": out,
                })
            })
            .collect();
        let timers_summary: Vec<Value> = timers
            .into_iter()
            .map(|t| {
                let msg = t
                    .get("message")
                    .and_then(Value::as_str)
                    .map(|s| clip(s, 200));
                json!({
                    "id": t.get("id").cloned().unwrap_or(Value::Null),
                    "label": t.get("label").cloned().unwrap_or(Value::Null),
                    "message": msg,
                    "delaySec": t.get("delaySec").cloned().unwrap_or(Value::Null),
                    "createdAt": t.get("createdAt").cloned().unwrap_or(Value::Null),
                    "fireAt": t.get("fireAt").cloned().unwrap_or(Value::Null),
                    "firedAt": t.get("firedAt").cloned().unwrap_or(Value::Null),
                    "status": t.get("status").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        Some((Value::Array(jobs_summary), Value::Array(timers_summary)))
    }

    /// What pi is doing, from its extension's live file (pi doesn't ask on its screen).
    fn pi_state(&self, t: &Term) -> Value {
        let live = SafeDir::open(&t.folder)
            .and_then(|d| d.subdir("state/pi-live", false))
            .ok()
            .and_then(|d| d.read(jardin_agents::piconv::LIVE, 8 << 20).ok().flatten())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(Value::is_object);
        let Some(live) = live else {
            return json!({"state": "starting", "detail": null});
        };
        let mut st = json!({"state": if live["state"] == "working" { "working" } else { "idle" }, "detail": null});
        if let Some(m) = live["model"].as_str() {
            st["model"] = m.into();
        }
        if let Some(c) = live["sessionId"].as_str() {
            st["conversation"] = c.into();
        }
        if let Some(jobs) = live.get("backgroundJobs").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
            st["background_jobs"] = jobs.clone();
        }
        if let Some(timers) = live.get("timers").filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
            st["timers"] = timers.clone();
        }
        st
    }

    fn follow_pi(&self, t: &Term, st: &Value) {
        let Ok(row) = self.row(&t.sid) else { return };
        let mut conv = st["conversation"].as_str().map(str::to_string);
        if conv.is_none() {
            let dir = t.folder.join("state/pi-sessions");
            conv = jardin_agents::piconv::newest(&dir).and_then(|p| {
                CONV_ID
                    .find(&p.file_stem().unwrap_or_default().to_string_lossy())
                    .map(|m| m.as_str().to_string())
            });
        }
        if let Some(c) =
            conv.filter(|c| CONV_ID.is_match(c) && Some(c) != row.conversation.as_ref())
        {
            if self.conv_path(&row, Some(&c)).is_some() {
                let _ = db::set(&self.db, &t.sid, &[("conversation", c.into())]);
            }
        }
    }

    fn pi_title(&self, t: &Term) {
        let Ok(row) = self.row(&t.sid) else { return };
        if !row.title_auto {
            return;
        }
        let title = lock(&t.conv).as_ref().and_then(|c| c.title());
        if let Some(title) = agylog::title_from(title.as_deref()).filter(|x| *x != row.title) {
            let _ = db::set(&self.db, &t.sid, &[("title", title.into())]);
            self.notify(&t.sid);
        }
    }

    /// Reads on in agy's newest log: the conversation (to resume), a title, every input agy got.
    fn read_log(&self, t: &Term) {
        let Ok(state) = SafeDir::open(&t.folder).and_then(|d| d.subdir("state", false)) else {
            return;
        };
        let Ok(logs) = state.subdir(AGY_LOGS, false) else {
            return;
        };
        let mut newest: Option<(f64, String)> = None;
        for (name, kind) in logs.list().unwrap_or_default() {
            if kind != rustix::fs::FileType::RegularFile
                || !name.starts_with("cli-")
                || !name.ends_with(".log")
            {
                continue;
            }
            let Ok(f) = logs.open_file(&name) else {
                continue;
            };
            let m = f
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            if m >= t.started - 5.0 && newest.as_ref().is_none_or(|(n, _)| m >= *n) {
                newest = Some((m, name));
            }
        }
        let Some((_, name)) = newest else { return };
        let mut follow = lock(&t.log);
        let path = logs.display(&name);
        if follow.path.as_ref() != Some(&path) {
            *follow = LogFollow {
                path: Some(path),
                pos: 0,
                log: follow.log.take(),
            };
        }
        let Ok(mut f) = logs.open_file(&name) else {
            return;
        };
        if f.seek(SeekFrom::Start(follow.pos)).is_err() {
            return;
        }
        let mut chunk = Vec::new();
        let _ = (&mut f).take(16 << 20).read_to_end(&mut chunk);
        let Some(cut) = chunk.iter().rposition(|b| *b == b'\n').map(|i| i + 1) else {
            return;
        };
        follow.pos += cut as u64;
        let text = String::from_utf8_lossy(&chunk[..cut]).into_owned();
        let log = agylog::parse(text.lines(), None, follow.log.take());
        let conversation = log.conversation.clone();
        let first = log.first_input.clone();
        follow.log = Some(log);
        drop(follow);
        let Ok(row) = self.row(&t.sid) else { return };
        let mut cols: Vec<(&'static str, Value)> = Vec::new();
        if let Some(c) = conversation.filter(|c| Some(c) != row.conversation.as_ref()) {
            cols.push(("conversation", c.into()));
        }
        if row.title_auto {
            if let Some(title) = agylog::title_from(first.as_deref()).filter(|x| *x != row.title) {
                cols.push(("title", title.into()));
            }
        }
        let _ = db::set(&self.db, &t.sid, &cols);
    }

    /// Inputs the agent recorded receiving that no person sent from this app, kept in the
    /// session's folder (outside the sandbox) and counted in its summary.
    fn reconcile(&self, t: &Term) {
        let received: Vec<Received> = if t.agent == "agy" {
            lock(&t.log)
                .log
                .as_ref()
                .map(|l| {
                    l.inputs_seen
                        .iter()
                        .map(|i| Received {
                            at: i.at,
                            text: i.text.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            let mut conv = lock(&t.conv);
            conv.as_mut()
                .map(|c| {
                    c.user_inputs()
                        .into_iter()
                        .filter_map(|u| u.at.map(|at| Received { at, text: u.text }))
                        .collect()
                })
                .unwrap_or_default()
        };
        let ledger = t.ledger_tail(20_000);
        let unmatched = jardin_provenance::reconcile(&ledger, &received, t.started);
        let n = unmatched.len();
        // The list first, then the count: whoever sees the count can read the list.
        if let Ok(text) = serde_json::to_string(&unmatched) {
            let tmp = t.folder.join("unmatched.json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, t.folder.join("unmatched.json"));
            }
        }
        let before = t.unmatched.swap(n, Ordering::Relaxed);
        if n != before {
            if n > before {
                tracing::warn!(session = %t.sid, unmatched = n, "the agent received input that wasn't sent from this app");
            }
            let _ = db::set(&self.db, &t.sid, &[("unmatched_inputs", (n as i64).into())]);
            self.notify(&t.sid);
        }
    }

    /// The session's input ledger (newest `limit`) and the inputs nobody sent.
    pub fn inputs(&self, sid: &str, limit: usize) -> ApiResult<Value> {
        self.row(sid)?;
        let folder = self.folder(sid)?;
        let entries = jardin_provenance::ledger_read(&folder.join("inputs.jsonl"), limit)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let entries: Vec<Value> = entries
            .into_iter()
            .rev()
            // An alarm being set shows what it was set to; a firing, the line it came from.
            .map(|e| json!({"seq": e.seq, "at": e.at, "class": e.class, "len": e.len, "sha256": e.sha256, "client": e.client, "preview": e.preview,
                "alarm": e.alarm, "alarm_of": e.alarm_of}))
            .collect();
        let unmatched: Value = std::fs::read_to_string(folder.join("unmatched.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(json!([]));
        let intact = jardin_provenance::Ledger::verify(&folder.join("inputs.jsonl"))
            .ok()
            .flatten()
            .is_none();
        Ok(json!({"entries": entries, "unmatched": unmatched, "intact": intact}))
    }

    // ------------------------------------------------------------ the chat view

    /// The session's conversation file: agy's `conversations/<id>.db`, pi's `<time>_<id>.jsonl`
    /// (in its own folder of conversations). None while there is none. Checked to be a regular
    /// file reached without symlinks: the agent's state is the agent's to write.
    fn conv_path(&self, row: &SessionRow, conv: Option<&str>) -> Option<PathBuf> {
        let conv = conv
            .or(row.conversation.as_deref())
            .filter(|c| CONV_ID.is_match(c) && c.len() == 36)?;
        let state = SafeDir::open(&self.sessions_dir.join(&row.id))
            .and_then(|d| d.subdir("state", false))
            .ok()?;
        if row.agent == "pi" {
            let dir = state.subdir("pi-sessions", false).ok()?;
            let mut found = Vec::new();
            find_named(&dir, "", &format!("_{conv}.jsonl"), 3, &mut found);
            found.sort();
            return found.pop().map(|rel| dir.display(&rel));
        }
        let rel = format!("{AGY_CONVS}/{conv}.db");
        matches!(
            state.kind(&rel),
            Ok(Some(rustix::fs::FileType::RegularFile))
        )
        .then(|| state.display(&rel))
    }

    fn open_conversation(&self, sid: &str, path: PathBuf) -> AnyConversation {
        let live = (path.extension().is_some_and(|e| e == "jsonl")).then(|| {
            self.sessions_dir
                .join(sid)
                .join("state/pi-live")
                .join(jardin_agents::piconv::LIVE)
        });
        AnyConversation::open(path, live)
    }

    const CHAT_PAGE: usize = 30;

    pub fn chat(&self, sid: &str) -> ApiResult<Value> {
        self.chat_page(sid, None, None)
    }

    pub fn chat_page(
        &self,
        sid: &str,
        before: Option<&str>,
        conversation: Option<&str>,
    ) -> ApiResult<Value> {
        let row = self.row(sid)?;
        let stale = || bad("History changed; reload the conversation");
        if let Some(cursor) = before {
            if conversation.is_none() {
                return Err(stale());
            }
            if let Some(seq) = cursor.strip_prefix("live:") {
                let t = self.term(sid).ok_or_else(stale)?;
                let page = Self::snapshot(&t, Some(seq.parse().map_err(|_| stale())?));
                if page["conversation"].as_str() != conversation {
                    return Err(stale());
                }
                return Ok(page);
            }
        }
        let Some(p) = self.conv_path(&row, None) else {
            return Ok(json!({"conversation": null, "agent": row.agent, "steps": []}));
        };
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned());
        if before.is_some() && stem.as_deref() != conversation {
            return Err(stale());
        }
        let (entries, next) = if row.agent == "pi" {
            let live = self
                .sessions_dir
                .join(sid)
                .join("state/pi-live")
                .join(jardin_agents::piconv::LIVE);
            jardin_agents::piconv::Conversation::new(p, Some(live))
                .page(before, Self::CHAT_PAGE)
                .map_err(bad)?
        } else {
            let idx = before.map(str::parse).transpose().map_err(|_| stale())?;
            let (entries, next) =
                jardin_agents::agyconv::page(&p, idx, Self::CHAT_PAGE).map_err(bad)?;
            (entries, next.map(|i| i.to_string()))
        };
        Ok(json!({"conversation": stem, "agent": row.agent, "steps": entries, "before": next}))
    }

    pub fn chat_step(&self, sid: &str, eid: &str) -> ApiResult<Value> {
        let row = self.row(sid)?;
        let p = self
            .conv_path(&row, None)
            .ok_or_else(|| ApiError::not_found("No such step in the conversation"))?;
        let mut c = self.open_conversation(sid, p);
        c.full(eid)
            .map(|e| e.to_json())
            .ok_or_else(|| ApiError::not_found("No such step in the conversation"))
    }

    /// Reads what changed in the session's conversation into its steps: whether it is another
    /// conversation now, and the changes.
    fn poll_steps(&self, t: &Term) -> (bool, Vec<Value>) {
        let Ok(row) = self.row(&t.sid) else {
            return (false, Vec::new());
        };
        let conv = if t.agent == "agy" {
            lock(&t.log)
                .log
                .as_ref()
                .and_then(|l| l.conversation.clone())
        } else {
            lock(&t.state)["conversation"].as_str().map(str::to_string)
        };
        let Some(p) = self.conv_path(&row, conv.as_deref()) else {
            return (false, Vec::new());
        };
        let mut c = lock(&t.conv);
        let mut reset = false;
        if c.as_ref().is_none_or(|x| x.path() != p) {
            reset = true;
            *c = Some(self.open_conversation(&t.sid, p));
        }
        let changes = c.as_mut().map(|x| x.changes()).unwrap_or_default();
        reset |= changes.len() > Self::CHAT_PAGE;
        let mut out = Vec::new();
        let mut steps = lock(&t.steps);
        let name = c
            .as_ref()
            .and_then(|c| c.path().file_stem())
            .and_then(|s| s.to_str());
        if steps.name.as_deref() != name {
            *steps = Default::default();
            steps.name = name.map(str::to_owned);
        }
        for ch in changes {
            // Live entries move when a message is committed. A late 'gone' for a
            // temporary ID must not remove the persisted entry now at its sequence.
            if let Some(seq) = steps.by_id.remove(ch.id()) {
                if steps.by_seq.get(&seq).is_some_and(|s| s["id"] == ch.id()) {
                    steps.by_seq.remove(&seq);
                }
            }
            let v = ch.to_json();
            if !reset {
                out.push(v.clone());
            }
            if let Some(entry) = ch.entry() {
                steps.by_id.insert(entry.id.clone(), entry.seq);
                steps.by_seq.insert(entry.seq, v);
            }
        }
        (reset, out)
    }

    // Serialize only the requested window, not the follower's entire cache.
    fn snapshot(t: &Term, before: Option<i64>) -> Value {
        let steps = lock(&t.steps);
        let mut range = steps.by_seq.range(..before.unwrap_or(i64::MAX)).rev();
        let mut window: Vec<_> = range
            .by_ref()
            .take(Self::CHAT_PAGE)
            .map(|(_, v)| v)
            .collect();
        window.reverse();
        let next = range.next().map(|_| format!("live:{}", window[0]["seq"]));
        json!({"type":"steps", "reset":true, "agent":t.agent, "conversation":steps.name,
            "steps":window, "before":next})
    }

    fn push_steps(&self, t: &Term, force_reset: bool) {
        let (reset, changes) = self.poll_steps(t);
        if !(reset || force_reset || !changes.is_empty()) {
            return;
        }
        if reset || force_reset {
            t.tell(Self::snapshot(t, None));
        } else {
            t.tell(json!({"type": "steps", "steps": changes}));
        }
    }

    // ------------------------------------------------------------ terminal clients

    /// A terminal client that just came: what it needs first, and the streams to follow.
    pub fn attach_client(&self, sid: &str) -> Option<ClientFeed> {
        self.attach_client_opts(sid, true)
    }

    pub fn attach_client_opts(&self, sid: &str, with_scrollback: bool) -> Option<ClientFeed> {
        let t = self.term(sid)?;
        t.clients.fetch_add(1, Ordering::Relaxed);
        let output = t.subscribe_output();
        let events = t.subscribe_events();
        let steps = if sid == "account" {
            None
        } else {
            // Only the session worker consumes changes. Attaching another tab must not
            // swallow a delta meant for the clients that are already watching.
            Some(Self::snapshot(&t, None))
        };
        Some(ClientFeed {
            state: lock(&t.state).clone(),
            guard: (sid == "account").then(|| self.guard_state(sid)),
            scrollback: if with_scrollback {
                t.scrollback()
            } else {
                Vec::new()
            },
            output,
            events,
            steps,
        })
    }

    pub fn scrollback(&self, sid: &str) -> Vec<u8> {
        self.term(sid).map(|t| t.scrollback()).unwrap_or_default()
    }

    pub fn detach_client(&self, sid: &str) {
        if let Some(t) = self.term(sid) {
            t.clients.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn exists(&self, sid: &str) -> bool {
        self.folder(sid).is_ok() && (sid == "account" || self.row(sid).is_ok())
    }

    fn running_term(&self, sid: &str) -> ApiResult<Arc<Term>> {
        self.term(sid)
            .filter(|t| t.running())
            .ok_or_else(|| ApiError::bad_request("The session isn't running"))
    }

    /// Keys, a paste, or the terminal's own reply, from the terminal view: written as they are.
    pub async fn submit(&self, input: HumanInput) -> ApiResult<()> {
        if !term::is_terminal_class(input.class()) {
            return Err(ApiError::bad_request("not terminal input"));
        }
        let t = self.running_term(input.session())?;
        t.write(input, Written::AsIs).await.map_err(bad)?;
        self.human_input(&t.sid);
        Ok(())
    }

    /// Your message from the chat view, into the agent's prompt: pasted (as a terminal pastes,
    /// when the agent has bracketed paste on), then Enter. A /command is typed, so the agent's
    /// menu takes it.
    pub async fn send_message(&self, input: HumanInput) -> ApiResult<()> {
        if input.class() != InputClass::Message {
            return Err(ApiError::bad_request("not a message"));
        }
        let t = self.running_term(input.session())?;
        let bytes = message_bytes(&t, &input.text())?;
        if t.agent == "agy" {
            let st = termstate::read(&t.lines());
            if matches!(
                st.state,
                termstate::State::Choice | termstate::State::Trust | termstate::State::Signin
            ) {
                return Err(ApiError::bad_request(
                    "agy is asking you something first: answer it, or press Esc",
                ));
            }
        }
        t.write(input, Written::Message(bytes)).await.map_err(bad)?;
        self.human_input(&t.sid);
        Ok(())
    }

    /// A click on one of the options agy shows: the arrow keys from the highlighted one to it,
    /// then Enter. Only if the screen still shows that question with that option.
    pub async fn choose(
        &self,
        input: HumanInput,
        index: usize,
        question: Option<&str>,
    ) -> ApiResult<()> {
        if input.class() != InputClass::Choice {
            return Err(ApiError::bad_request("not a choice"));
        }
        let t = self.running_term(input.session())?;
        if t.agent != "agy" {
            return Err(ApiError::bad_request("Answer it in the terminal"));
        }
        let st = termstate::read(&t.lines());
        let label = input.text();
        let ok = st.choice.as_ref().is_some_and(|c| {
            c.question.as_deref() == question
                && index < c.options.len()
                && c.options[index] == label
        });
        let Some(choice) = st.choice.filter(|_| ok) else {
            return Err(ApiError::bad_request(
                "agy's screen has changed since: look again",
            ));
        };
        let (_, app) = t.modes();
        let moves = index as i64 - choice.selected as i64;
        let mut keys: Vec<Vec<u8>> = (0..moves.unsigned_abs())
            .map(|_| arrow(moves < 0, app))
            .collect();
        keys.push(b"\r".to_vec());
        t.write(input, Written::Keys(keys)).await.map_err(bad)?;
        self.human_input(&t.sid);
        Ok(())
    }

    pub fn resize(&self, sid: &str, cols: u16, rows: u16) {
        if let Some(t) = self.term(sid) {
            t.resize(cols, rows);
        }
    }

    pub fn ui(&self) -> &UiHub {
        &self.ui
    }
}

/// Runs one step of a session's watch, so a reader that fails (a file in a shape nobody
/// expected) is logged, not the end of watching the session (and of noticing it exit).
fn guarded<T: Default>(sid: &str, what: &str, f: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(e) => {
            let msg = e
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| e.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            tracing::error!(session = sid, step = what, error = %msg, "a session watch step failed");
            T::default()
        }
    }
}

/// Files beneath `dir` whose name ends with `suffix`, at most `depth` folders down, without
/// following symlinks (pi keeps sessions in a folder per working folder).
fn find_named(dir: &SafeDir, prefix: &str, suffix: &str, depth: usize, out: &mut Vec<String>) {
    let here = if prefix.is_empty() {
        None
    } else {
        dir.subdir(prefix, false).ok()
    };
    let list = match &here {
        Some(d) => d.list(),
        None => dir.list(),
    };
    for (name, kind) in list.unwrap_or_default() {
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if kind == rustix::fs::FileType::RegularFile && name.ends_with(suffix) {
            out.push(rel);
        } else if kind == rustix::fs::FileType::Directory && depth > 0 {
            find_named(dir, &rel, suffix, depth - 1, out);
        }
    }
}

/// The JSON of a step change, for code outside this crate.
pub fn change_json(c: &jardin_agents::Change) -> Value {
    serde_json::to_value(c).unwrap_or(Value::Null)
}

#[allow(dead_code)]
fn _assert_send(c: Map<String, Value>) -> Map<String, Value> {
    c
}
