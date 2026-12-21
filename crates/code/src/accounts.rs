//! Accounts: who a code session's agent is signed in as.
//!
//! - An **agy account** is an agy sign-in (its keyring and state files), kept in
//!   `code/accounts/<id>/state/`. Every new agy session starts with a copy of it; a stopped
//!   session can change to another account (its sign-in is replaced, its conversation kept).
//! - A **pi account** is a pi configuration (`~/.pi/agent`: sign-ins, models, settings,
//!   extensions), kept in `code/accounts/<id>/state/pi/`. Its sessions share it (pi locks the
//!   files itself), so a sign-in or setting changed in one is there for all.
//!
//! An account's own notes are `signin.json` next to its state, which no sandbox sees: your name
//! for it, the email agy last said, what agy's telemetry check said, the Colab credential, and
//! for pi the ports on this computer its sessions may reach. Its state folder is written by the
//! agent (in the sign-in terminal, or every pi session), so it is only ever read and copied
//! through [`SafeDir`], never by following what's in it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use jardin_core::{ApiError, ApiResult};
use jardin_store::Db;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::adapters;
use crate::consts::{IDENTITY_FILES, PI_CONFIG_FILES, PI_SKIP, SIGNIN_FILES};
use crate::fsx::SafeDir;

pub static ACCOUNT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{6}$").unwrap());
const KEYRING: &str = "local/share/keyrings/login.keyring";
const FILE_CAP: u64 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Agy,
    Pi,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Agy => "agy",
            Kind::Pi => "pi",
        }
    }
    pub fn parse(s: &str) -> ApiResult<Kind> {
        match s {
            "agy" => Ok(Kind::Agy),
            "pi" => Ok(Kind::Pi),
            _ => Err(ApiError::bad_request(format!("No agent {s:?}: agy or pi"))),
        }
    }
}

pub struct Accounts {
    pub dir: PathBuf,
    db: Db,
    config: Arc<dyn jardin_core::config::ConfigSource>,
}

fn bad(e: impl std::fmt::Display) -> ApiError {
    ApiError::bad_request(e.to_string())
}

impl Accounts {
    pub fn new(dir: PathBuf, db: Db, config: Arc<dyn jardin_core::config::ConfigSource>) -> Self {
        Self { dir, db, config }
    }

    pub fn ids(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| ACCOUNT_ID.is_match(n))
            .collect();
        out.sort();
        out
    }

    pub fn new_id(&self) -> String {
        loop {
            let aid = jardin_core::ids::token_hex(3);
            if !self.dir.join(&aid).exists() {
                return aid;
            }
        }
    }

    /// The account's folder; an error naming it when there's no such account.
    pub fn account_dir(&self, aid: &str) -> ApiResult<PathBuf> {
        let d = self.dir.join(aid);
        if !ACCOUNT_ID.is_match(aid) || !d.is_dir() {
            return Err(ApiError::bad_request(format!(
                "No account {aid:?} (Settings › Accounts)"
            )));
        }
        Ok(d)
    }

    /// The account's state folder, opened safely (made if missing).
    pub fn state(&self, aid: &str) -> ApiResult<SafeDir> {
        let d = self.account_dir(aid)?;
        SafeDir::open(&d)
            .and_then(|d| d.subdir("state", true))
            .map_err(bad)
    }

    pub fn meta(&self, aid: &str) -> Map<String, Value> {
        if !ACCOUNT_ID.is_match(aid) {
            return Map::new();
        }
        std::fs::read_to_string(self.dir.join(aid).join("signin.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    pub fn save_meta(&self, aid: &str, meta: &Map<String, Value>) -> ApiResult<()> {
        let d = self.account_dir(aid)?;
        let dir = SafeDir::open(&d).map_err(bad)?;
        dir.write_atomic("signin.json", serde_json::to_string(meta)?.as_bytes())
            .map_err(bad)
    }

    pub fn kind(&self, aid: Option<&str>) -> Kind {
        match aid {
            Some(a) if self.meta(a).get("kind").and_then(Value::as_str) == Some("pi") => Kind::Pi,
            _ => Kind::Agy,
        }
    }

    /// A pi account's configuration folder (pi's `~/.pi/agent`), shared by its sessions.
    pub fn pi_dir(&self, aid: &str) -> ApiResult<PathBuf> {
        Ok(self.account_dir(aid)?.join("state").join("pi"))
    }

    fn sessions_of(&self, aid: &str) -> i64 {
        self.db
            .q1(
                "select count(*) as n from code_sessions where account=?",
                [aid],
            )
            .ok()
            .flatten()
            .and_then(|r| r.get("n").and_then(Value::as_i64))
            .unwrap_or(0)
    }

    /// The ports on this computer a pi account's sessions may reach (local model servers):
    /// only what you set in Settings › Accounts. Never read from the account's own files, which
    /// its sessions can change.
    pub fn local_ports(&self, aid: &str) -> Vec<u16> {
        let mut ports: Vec<u16> = self
            .meta(aid)
            .get("local_ports")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_u64)
                    .filter(|p| (1..=65535).contains(p))
                    .map(|p| p as u16)
                    .collect()
            })
            .unwrap_or_default();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    /// What a pi configuration is set up for, read from its files: providers signed in or
    /// configured, the default model. Never a secret.
    pub fn pi_info(&self, aid: &str) -> Value {
        let folder = self.pi_dir(aid).unwrap_or_default();
        let dir = SafeDir::open(&folder).ok();
        let read = |name: &str| -> Map<String, Value> {
            dir.as_ref()
                .and_then(|d| d.read(name, 4 << 20).ok().flatten())
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default()
        };
        let (auth, models, settings) = (
            read("auth.json"),
            read("models.json"),
            read("settings.json"),
        );
        let mut providers: BTreeSet<String> = auth.keys().cloned().collect();
        if let Some(p) = models.get("providers").and_then(Value::as_object) {
            providers.extend(p.keys().cloned());
        }
        let model: Vec<String> = ["defaultProvider", "defaultModel"]
            .iter()
            .filter_map(|k| settings.get(*k))
            .filter(|v| !v.is_null() && v.as_str() != Some(""))
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .collect();
        let mut at: Option<f64> = None;
        if let Some(d) = &dir {
            for f in PI_CONFIG_FILES {
                if let Ok(file) = d.open_file(f) {
                    if let Ok(m) = file.metadata().and_then(|m| m.modified()) {
                        let t = m
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs_f64())
                            .unwrap_or(0.0);
                        at = Some(at.map_or(t, |a: f64| a.max(t)));
                    }
                }
            }
        }
        json!({
            "present": !providers.is_empty(),
            "providers": providers.into_iter().collect::<Vec<_>>(),
            "model": if model.is_empty() { Value::Null } else { model.join("/").into() },
            "folder": folder.to_string_lossy(),
            "at": at,
        })
    }

    /// The email agy said it signed in as, from the account's newest logs.
    fn email_from_logs(&self, aid: &str) -> Option<String> {
        let state = self.state(aid).ok()?;
        let logs = state.subdir("gemini/antigravity-cli/log", false).ok()?;
        let mut names: Vec<String> = logs
            .list()
            .ok()?
            .into_iter()
            .map(|(n, _)| n)
            .filter(|n| n.starts_with("cli-") && n.ends_with(".log"))
            .collect();
        names.sort();
        for n in names.iter().rev().take(3) {
            if let Ok(Some(text)) = logs.read_string(n, 64 << 20) {
                if let Some(e) = adapters::agy_log_email(&text) {
                    return Some(e);
                }
            }
        }
        None
    }

    /// Saves the model selected in a pi account's setup terminal as the default for new
    /// sessions (`defaultProvider` / `defaultModel` in its `settings.json`). Returns whether it
    /// changed anything.
    pub fn set_pi_default_model(&self, aid: &str, model: &str) -> ApiResult<bool> {
        if self.kind(Some(aid)) != Kind::Pi {
            return Ok(false);
        }
        let (provider, model_id) = model.split_once('/').ok_or_else(|| {
            ApiError::bad_request("The selected model has no provider: expected provider/model")
        })?;
        let bad_id = |s: &str| {
            s.is_empty()
                || s.len() > 200
                || s.chars().any(|c| c.is_control() || c.is_whitespace())
        };
        if bad_id(provider) || bad_id(model_id) {
            return Err(ApiError::bad_request("That isn't a model id"));
        }
        let folder = self.pi_dir(aid)?;
        let dir = SafeDir::open(&folder).map_err(bad)?;
        let mut settings: Map<String, Value> = dir
            .read("settings.json", 4 << 20)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if settings.get("defaultProvider").and_then(Value::as_str) == Some(provider)
            && settings.get("defaultModel").and_then(Value::as_str) == Some(model_id)
        {
            return Ok(false);
        }
        settings.insert("defaultProvider".into(), provider.into());
        settings.insert("defaultModel".into(), model_id.into());
        let mut text = serde_json::to_string_pretty(&Value::Object(settings))?;
        text.push('\n');
        dir.write_atomic("settings.json", text.as_bytes())
            .map_err(bad)?;
        tracing::info!(account = aid, provider, model = model_id, "pi default model saved");
        Ok(true)
    }

    pub fn colab_file(&self, aid: Option<&str>) -> PathBuf {
        let own = aid.filter(|a| ACCOUNT_ID.is_match(a)).and_then(|a| {
            self.meta(a)
                .get("colab_credentials")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
        let cfg = self.config.config();
        let path = own
            .or_else(|| {
                cfg.get("code_colab_credentials")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "~/.config/agy-sandboxed/colab-credentials.json".into());
        expand_home(&path)
    }

    pub fn present(&self, aid: &str) -> bool {
        match self.kind(Some(aid)) {
            Kind::Pi => self
                .pi_info(aid)
                .get("present")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            Kind::Agy => self.dir.join(aid).join("state").join(KEYRING).is_file(),
        }
    }

    /// One account as the API shows it.
    pub fn account(&self, aid: &str, signing_in: bool) -> ApiResult<Value> {
        self.account_dir(aid)?;
        let mut meta = self.meta(aid);
        let default_for = |kind| self.default_account(kind).as_deref() == Some(aid);
        if self.kind(Some(aid)) == Kind::Pi {
            let mut out = json!({"id": aid, "kind": "pi", "email": null,
                                 "label": meta.get("label").and_then(Value::as_str).unwrap_or("")});
            if let (Value::Object(o), Value::Object(info)) = (&mut out, self.pi_info(aid)) {
                o.extend(info);
                o.insert(
                    "created".into(),
                    meta.get("created").cloned().unwrap_or(Value::Null),
                );
                o.insert("default".into(), default_for(Kind::Pi).into());
                o.insert("sessions".into(), self.sessions_of(aid).into());
                o.insert("colab_credentials".into(), "".into());
                o.insert("colab_available".into(), false.into());
                o.insert("telemetry".into(), Value::Null);
                o.insert("telemetry_at".into(), Value::Null);
                o.insert("signing_in".into(), signing_in.into());
                o.insert("local_ports".into(), json!(self.local_ports(aid)));
            }
            return Ok(out);
        }
        let keyring = self.dir.join(aid).join("state").join(KEYRING);
        let mut email = meta
            .get("email")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(e) = self.email_from_logs(aid) {
            email = Some(e);
        }
        if email.is_some() && email.as_deref() != meta.get("email").and_then(Value::as_str) {
            meta.insert("email".into(), email.clone().into());
            let _ = self.save_meta(aid, &meta);
        }
        let at = std::fs::metadata(&keyring)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64());
        Ok(json!({
            "id": aid, "kind": "agy", "email": email,
            "label": meta.get("label").and_then(Value::as_str).unwrap_or(""),
            "present": keyring.is_file(), "at": at,
            "created": meta.get("created").cloned().unwrap_or(Value::Null),
            "default": default_for(Kind::Agy), "sessions": self.sessions_of(aid),
            "colab_credentials": meta.get("colab_credentials").and_then(Value::as_str).unwrap_or(""),
            "colab_available": self.colab_file(Some(aid)).is_file(),
            "telemetry": meta.get("telemetry").cloned().unwrap_or(Value::Null),
            "telemetry_at": meta.get("telemetry_at").cloned().unwrap_or(Value::Null),
            "signing_in": signing_in,
        }))
    }

    pub fn list(&self, signing_in: Option<&str>) -> Vec<Value> {
        let mut out: Vec<Value> = self
            .ids()
            .iter()
            .filter_map(|a| self.account(a, signing_in == Some(a.as_str())).ok())
            .collect();
        out.sort_by(|a, b| {
            let ka = (
                a["created"].as_f64().unwrap_or(0.0),
                a["id"].as_str().unwrap_or("").to_string(),
            );
            let kb = (
                b["created"].as_f64().unwrap_or(0.0),
                b["id"].as_str().unwrap_or("").to_string(),
            );
            ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal)
        });
        out
    }

    fn default_key(kind: Kind) -> &'static str {
        match kind {
            Kind::Agy => "code_default_account",
            Kind::Pi => "code_default_account_pi",
        }
    }

    /// The account new sessions of an agent start from: the one you chose, else the first
    /// signed in (agy) or set up (pi).
    pub fn default_account(&self, kind: Kind) -> Option<String> {
        let ids: Vec<String> = self
            .ids()
            .into_iter()
            .filter(|a| self.kind(Some(a)) == kind)
            .collect();
        if let Some(aid) = self.db.kv_get::<String>(Self::default_key(kind)) {
            if ids.contains(&aid) {
                return Some(aid);
            }
        }
        let mut signed: Vec<String> = ids.into_iter().filter(|a| self.present(a)).collect();
        signed.sort_by(|a, b| {
            let ka = self
                .meta(a)
                .get("created")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let kb = self
                .meta(b)
                .get("created")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            ka.partial_cmp(&kb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.cmp(b))
        });
        signed.into_iter().next()
    }

    pub fn new_account(&self, label: &str, kind: Kind) -> ApiResult<String> {
        let aid = self.new_id();
        for sub in ["state", "workspace"] {
            std::fs::create_dir_all(self.dir.join(&aid).join(sub))?;
        }
        if kind == Kind::Pi {
            std::fs::create_dir_all(self.dir.join(&aid).join("state").join("pi"))?;
        }
        let mut meta = Map::new();
        meta.insert(
            "label".into(),
            label.trim().chars().take(80).collect::<String>().into(),
        );
        meta.insert("created".into(), jardin_core::time::now().into());
        if kind != Kind::Agy {
            meta.insert("kind".into(), kind.as_str().into());
        }
        self.save_meta(&aid, &meta)?;
        Ok(aid)
    }

    /// What agy's own check last said about an account's telemetry ("on" or "off"), from its
    /// sign-in terminal or one of its sessions. True when it changed.
    pub fn note_telemetry(
        &self,
        aid: Option<&str>,
        telemetry_ok: bool,
        telemetry_on: bool,
        violation: Option<&str>,
    ) -> bool {
        let Some(aid) = aid.filter(|a| ACCOUNT_ID.is_match(a) && self.dir.join(a).is_dir()) else {
            return false;
        };
        let value = if telemetry_ok {
            "off"
        } else if telemetry_on || violation.is_some_and(|v| v.contains("telemetry is on")) {
            "on"
        } else {
            return false;
        };
        let mut meta = self.meta(aid);
        if meta.get("telemetry").and_then(Value::as_str) == Some(value) {
            return false;
        }
        meta.insert("telemetry".into(), value.into());
        meta.insert("telemetry_at".into(), jardin_core::time::now().into());
        let _ = self.save_meta(aid, &meta);
        tracing::info!(account = aid, telemetry = value, "agy account telemetry");
        true
    }

    /// A pi configuration in a folder: a project you ran pi-sandboxed in (its .pi/agent), pi's own
    /// folder (~/.pi/agent, or ~/.pi), or a folder laid out like it.
    fn pi_source(src: &Path) -> Option<PathBuf> {
        [
            src.join(".pi").join("agent"),
            src.join("agent"),
            src.to_path_buf(),
        ]
        .into_iter()
        .find(|d| d.is_dir() && PI_CONFIG_FILES.iter().any(|f| d.join(f).is_file()))
    }

    /// Copies a pi configuration (sign-ins, models, settings, MCP servers, extensions, skills;
    /// not its conversations) into the pi account given, or a new one.
    pub fn import_pi(
        &self,
        folder: &str,
        aid: Option<&str>,
        label: &str,
        signing_in: Option<&str>,
    ) -> ApiResult<Value> {
        let src = Self::pi_source(&expand_home(folder)).ok_or_else(|| {
            ApiError::bad_request(format!("No pi configuration in {folder}: expected .pi/agent with auth.json, models.json or settings.json"))
        })?;
        if let Some(a) = aid {
            if self.kind(Some(a)) != Kind::Pi {
                return Err(ApiError::bad_request("That account is agy's, not pi's"));
            }
        }
        let new = aid.is_none();
        let aid = match aid {
            Some(a) => a.to_string(),
            None => self.new_account(label, Kind::Pi)?,
        };
        if signing_in == Some(aid.as_str()) {
            return Err(ApiError::bad_request(
                "The terminal is open for this account; close it first",
            ));
        }
        let state = self.state(&aid)?;
        state.remove_tree("pi").map_err(bad)?;
        let dst = state.subdir("pi", true).map_err(bad)?;
        let srcdir = SafeDir::open(&src).map_err(bad)?;
        for (name, _) in srcdir.list().map_err(bad)? {
            if !PI_SKIP.contains(&name.as_str()) {
                srcdir
                    .copy_tree(&name, &dst, &name, FILE_CAP)
                    .map_err(bad)?;
            }
        }
        if let Ok(f) = dst.open_file("auth.json") {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        let mut meta = self.meta(&aid);
        meta.insert("at".into(), jardin_core::time::now().into());
        meta.insert("from".into(), src.to_string_lossy().into());
        if !label.trim().is_empty() {
            meta.insert(
                "label".into(),
                label.trim().chars().take(80).collect::<String>().into(),
            );
        }
        self.save_meta(&aid, &meta)?;
        tracing::info!(account = %aid, from = %src.display(), "pi account configuration {}", if new { "copied" } else { "replaced" });
        self.account(&aid, false)
    }

    /// Copies agy's sign-in from an agy-sandboxed project (its .agy-sandbox), or a folder laid out
    /// like one, into the account given, or the one signed in as the same email, or a new one. A
    /// folder with a pi configuration and no agy sign-in, or a pi account, is pi's.
    pub fn import_signin(
        &self,
        folder: &str,
        aid: Option<&str>,
        label: &str,
        signing_in: Option<&str>,
    ) -> ApiResult<Value> {
        let mut src = expand_home(folder);
        let has_agy = src.join(".agy-sandbox").is_dir() || src.join(KEYRING).is_file();
        if aid.is_some_and(|a| self.kind(Some(a)) == Kind::Pi)
            || (aid.is_none() && !has_agy && Self::pi_source(&src).is_some())
        {
            return self.import_pi(folder, aid, label, signing_in);
        }
        if src.join(".agy-sandbox").is_dir() {
            src = src.join(".agy-sandbox");
        }
        if !src.join(KEYRING).is_file() {
            return Err(ApiError::bad_request(format!(
                "No agy sign-in in {folder}: expected .agy-sandbox/local/share/keyrings/login.keyring"
            )));
        }
        let srcdir = SafeDir::open(&src).map_err(bad)?;
        let mut email: Option<String> = None;
        if let Ok(logs) = srcdir.subdir("gemini/antigravity-cli/log", false) {
            let mut names: Vec<String> = logs
                .list()
                .map_err(bad)?
                .into_iter()
                .map(|(n, _)| n)
                .filter(|n| n.starts_with("cli-"))
                .collect();
            names.sort();
            for n in names.iter().rev().take(3).rev() {
                if let Ok(Some(t)) = logs.read_string(n, 64 << 20) {
                    email = adapters::agy_log_email(&t).or(email);
                }
            }
        }
        let aid = match aid {
            Some(a) => {
                self.account_dir(a)?;
                Some(a.to_string())
            }
            None => email.as_ref().and_then(|e| {
                self.list(None)
                    .into_iter()
                    .find(|a| {
                        a["email"]
                            .as_str()
                            .is_some_and(|x| x.eq_ignore_ascii_case(e))
                    })
                    .and_then(|a| a["id"].as_str().map(str::to_string))
            }),
        };
        let new = aid.is_none();
        let aid = match aid {
            Some(a) => a,
            None => self.new_account(label, Kind::Agy)?,
        };
        if signing_in == Some(aid.as_str()) {
            return Err(ApiError::bad_request(
                "The sign-in terminal is open for this account; close it first",
            ));
        }
        let acct = SafeDir::open(&self.account_dir(&aid)?).map_err(bad)?;
        acct.remove_tree("state").map_err(bad)?;
        let state = acct.subdir("state", true).map_err(bad)?;
        for rel in SIGNIN_FILES {
            srcdir.copy_tree(rel, &state, rel, FILE_CAP).map_err(bad)?;
        }
        let mut meta = self.meta(&aid);
        meta.insert("email".into(), email.clone().into());
        meta.insert("at".into(), jardin_core::time::now().into());
        meta.insert("from".into(), src.to_string_lossy().into());
        if !label.trim().is_empty() {
            meta.insert(
                "label".into(),
                label.trim().chars().take(80).collect::<String>().into(),
            );
        }
        meta.entry("created")
            .or_insert_with(|| jardin_core::time::now().into());
        self.save_meta(&aid, &meta)?;
        tracing::info!(account = %aid, from = %src.display(), "agy sign-in {}", if new { "copied" } else { "replaced" });
        self.account(&aid, false)
    }

    pub fn update(&self, aid: &str, body: &Value) -> ApiResult<Value> {
        self.account_dir(aid)?;
        let mut meta = self.meta(aid);
        if let Some(l) = body.get("label").and_then(Value::as_str) {
            meta.insert(
                "label".into(),
                l.trim().chars().take(80).collect::<String>().into(),
            );
        }
        if let Some(c) = body.get("colab_credentials").and_then(Value::as_str) {
            meta.insert("colab_credentials".into(), c.trim().into());
        }
        if let Some(p) = body.get("local_ports") {
            let ports = p
                .as_array()
                .ok_or_else(|| ApiError::bad_request("local_ports is a list of port numbers"))?;
            let mut out = Vec::new();
            for v in ports {
                match v.as_u64() {
                    Some(n) if (1..=65535).contains(&n) => out.push(n),
                    _ => {
                        return Err(ApiError::bad_request(format!(
                            "{v} isn't a port (1 to 65535)"
                        )));
                    }
                }
            }
            out.sort_unstable();
            out.dedup();
            meta.insert("local_ports".into(), json!(out));
        }
        self.save_meta(aid, &meta)?;
        if body.get("default").and_then(Value::as_bool) == Some(true) {
            if !self.present(aid) {
                return Err(ApiError::bad_request("That account isn't signed in yet"));
            }
            self.db
                .kv_set(Self::default_key(self.kind(Some(aid))), &aid)?;
        }
        self.account(aid, false)
    }

    /// The account's sign-in is deleted here. agy sessions that started from it keep their own
    /// copy; pi sessions have none, and need another pi account to run again.
    pub fn forget(&self, aid: &str, signing_in: Option<&str>) -> ApiResult<()> {
        let d = self.account_dir(aid)?;
        if signing_in == Some(aid) {
            return Err(ApiError::bad_request(
                "The sign-in terminal is open for this account; close it first",
            ));
        }
        let key = Self::default_key(self.kind(Some(aid)));
        SafeDir::open(&self.dir)
            .and_then(|root| root.remove_tree(aid))
            .map_err(bad)?;
        let _ = d;
        if self.db.kv_get::<String>(key).as_deref() == Some(aid) {
            self.db.kv_set(key, &Value::Null)?;
        }
        Ok(())
    }

    /// Copies an agy account's identity (or the whole sign-in) into a session's state, replacing
    /// what's there, without following anything the session's agent left in its state.
    pub fn copy_identity(
        &self,
        aid: &str,
        session_state: &SafeDir,
        files: &[&str],
    ) -> ApiResult<()> {
        let src = self.state(aid)?;
        for rel in files {
            session_state.remove_tree(rel).map_err(bad)?;
            src.copy_tree(rel, session_state, rel, FILE_CAP)
                .map_err(bad)?;
        }
        Ok(())
    }

    pub fn signin_files() -> &'static [&'static str] {
        SIGNIN_FILES
    }
    pub fn identity_files() -> &'static [&'static str] {
        IDENTITY_FILES
    }
}

pub fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None if p == "~" => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()),
        None => PathBuf::from(p),
    }
}
