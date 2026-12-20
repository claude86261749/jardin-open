//! [`Google`]: the sign-ins, the access tokens made from them, and which sign-in each service
//! (Drive, Colab) uses for pi's code sessions.

use std::collections::HashMap;
use std::sync::Arc;

use http::Method;
use jardin_core::events::UiHub;
use jardin_core::{ApiError, ApiResult};
use jardin_store::Db;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::Http;
use crate::oauth::{self, DriveAccess, RefreshError, Refreshed};
use crate::secret::Secret;
use crate::store::{self, Credential};

/// What a pi session can be given Google access for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    /// Jardin's Drive tools (agents/pi_google.ts).
    Drive,
    /// Google's Colab MCP server.
    Colab,
}

impl Service {
    pub const ALL: [Service; 2] = [Service::Drive, Service::Colab];

    pub fn as_str(self) -> &'static str {
        match self {
            Service::Drive => "drive",
            Service::Colab => "colab",
        }
    }

    pub fn parse(s: &str) -> Option<Service> {
        match s {
            "drive" => Some(Service::Drive),
            "colab" => Some(Service::Colab),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Service::Drive => "Google Drive",
            Service::Colab => "Colab",
        }
    }

    fn fits(self, c: &Credential) -> bool {
        match self {
            Service::Drive => c.drive().is_some(),
            Service::Colab => c.colab(),
        }
    }
}

/// Where requests go: Google, except in tests.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub token: String,
    /// Drive's `about`, for the account's email (only for sign-ins with a Drive scope).
    pub drive_about: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            token: oauth::TOKEN_URL.into(),
            drive_about: "https://www.googleapis.com/drive/v3/about?fields=user%28emailAddress%29"
                .into(),
        }
    }
}

/// Which sign-in each service uses, and whether new pi sessions start with it on
/// (kv `google_use`). Off unless you choose.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Use {
    #[serde(default)]
    pub drive: Option<String>,
    #[serde(default)]
    pub colab: Option<String>,
    #[serde(default)]
    pub pi_drive: bool,
    #[serde(default)]
    pub pi_colab: bool,
}

const USE_KEY: &str = "google_use";

/// An access token: short-lived (an hour, as Google makes them).
#[derive(Debug, Clone)]
pub struct AccessToken {
    pub token: Secret,
    pub expires_at: f64,
    pub scopes: Vec<String>,
    pub credential: String,
}

impl AccessToken {
    /// As OAuth answers it, plus when it expires. Carries the token: only for whoever asked.
    pub fn to_json(&self) -> Value {
        let now = jardin_core::time::now();
        json!({
            "access_token": self.token.expose(), "token_type": "Bearer",
            "expires_at": self.expires_at, "expires_in": (self.expires_at - now).max(0.0).floor(),
            "scope": self.scopes.join(" "), "credential": self.credential,
        })
    }
}

struct Cached {
    token: Secret,
    expires_at: f64,
    scopes: Vec<String>,
}

/// A sign-in as the UI sends it (a new one, or a new token for one).
#[derive(Debug, Default, Deserialize)]
pub struct SigninInput {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
}

pub struct Google {
    db: Db,
    ui: UiHub,
    http: Http,
    endpoints: Endpoints,
    /// Access tokens by sign-in, in memory only. The lock is held through a refresh, so one
    /// refresh runs at a time and nobody refreshes what another just did.
    cache: tokio::sync::Mutex<HashMap<String, Cached>>,
}

fn label_of(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect()
}

/// An access token is handed out only with at least this long left.
pub const MIN_VALID_SECS: f64 = 300.0;

impl Google {
    pub fn new(db: Db, ui: UiHub) -> anyhow::Result<Arc<Self>> {
        Self::with_endpoints(db, ui, Endpoints::default())
    }

    pub fn with_endpoints(db: Db, ui: UiHub, endpoints: Endpoints) -> anyhow::Result<Arc<Self>> {
        store::migrate(&db)?;
        Ok(Arc::new(Self {
            db,
            ui,
            http: Http::new()?,
            endpoints,
            cache: tokio::sync::Mutex::new(HashMap::new()),
        }))
    }

    #[cfg(test)]
    pub(crate) fn db_for_tests(&self) -> Db {
        self.db.clone()
    }

    // ------------------------------------------------------------ what the UI shows

    pub fn uses(&self) -> Use {
        self.db.kv_get::<Use>(USE_KEY).unwrap_or_default()
    }

    /// The sign-in a service uses, if one is chosen and still fits it.
    fn chosen(&self, service: Service) -> Option<Credential> {
        let u = self.uses();
        let id = match service {
            Service::Drive => u.drive,
            Service::Colab => u.colab,
        }?;
        store::get(&self.db, &id).ok().filter(|c| service.fits(c))
    }

    /// A service's state for sessions: its sign-in, what it allows, and whether it works.
    pub fn service(&self, service: Service) -> Value {
        match self.chosen(service) {
            Some(c) => json!({
                "credential": c.id, "label": c.label, "ready": c.status == "ok",
                "access": match service {
                    Service::Drive => c.drive().map(DriveAccess::as_str),
                    Service::Colab => Some("colab"),
                },
            }),
            None => json!({"credential": null, "ready": false, "access": null}),
        }
    }

    /// Whether sessions can have the service: a sign-in is chosen for it.
    pub fn available(&self, service: Service) -> bool {
        self.chosen(service).is_some()
    }

    /// What Drive's sign-in allows, for the tools a session gets.
    pub fn drive_access(&self) -> Option<DriveAccess> {
        self.chosen(Service::Drive).and_then(|c| c.drive())
    }

    pub fn overview(&self) -> ApiResult<Value> {
        let creds: Vec<Value> = store::list(&self.db)?
            .iter()
            .map(Credential::to_json)
            .collect();
        Ok(json!({
            "credentials": creds,
            "use": self.uses(),
            "services": {"drive": self.service(Service::Drive), "colab": self.service(Service::Colab)},
        }))
    }

    pub fn notify(&self) {
        match self.overview() {
            Ok(o) => self.ui.send(json!({"type": "google", "google": o})),
            Err(e) => tracing::warn!(error = %e.detail, "google: overview"),
        }
    }

    /// Whether new pi sessions start with Drive and with Colab on (and the service is there).
    pub fn session_defaults(&self) -> (bool, bool) {
        let u = self.uses();
        (
            u.pi_drive && self.available(Service::Drive),
            u.pi_colab && self.available(Service::Colab),
        )
    }

    // ------------------------------------------------------------ changing the sign-ins

    /// Reads a pasted sign-in and the client to use with it: the fields you filled in, else
    /// the client in what you pasted, else rclone's own.
    fn signin(input: &SigninInput, token: &str) -> ApiResult<(Secret, String, Secret)> {
        let parsed = oauth::parse_signin(token)?;
        let id = input
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let secret = input
            .client_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Secret::new);
        if let Some(i) = &id {
            oauth::check_client_id(i)?;
        }
        if let Some(s) = &secret {
            oauth::check_client_secret(s.expose())?;
        }
        let client_id = id
            .or(parsed.client_id)
            .unwrap_or_else(|| oauth::RCLONE_CLIENT_ID.to_string());
        let client_secret = match secret.or(parsed.client_secret) {
            Some(s) => s,
            None if client_id == oauth::RCLONE_CLIENT_ID => {
                Secret::new(oauth::RCLONE_CLIENT_SECRET)
            }
            None => {
                return Err(ApiError::bad_request(
                    "That OAuth client needs its client secret too",
                ));
            }
        };
        Ok((parsed.refresh_token, client_id, client_secret))
    }

    async fn refresh(
        &self,
        client_id: &str,
        client_secret: &Secret,
        refresh_token: &Secret,
    ) -> Result<Refreshed, RefreshError> {
        let body = oauth::refresh_form(client_id, client_secret, refresh_token);
        let res = self
            .http
            .send(
                Method::POST,
                &self.endpoints.token,
                &[
                    ("content-type", "application/x-www-form-urlencoded"),
                    ("accept", "application/json"),
                ],
                body,
            )
            .await
            .map_err(|e| RefreshError::Failed(format!("Couldn't reach Google: {e:#}")))?;
        oauth::read_refresh(res.status, &res.body)
    }

    /// The Google account's email, from Drive (only for sign-ins that can read Drive).
    async fn drive_email(&self, token: &Secret) -> Option<String> {
        let auth = format!("Bearer {}", token.expose());
        let res = self
            .http
            .send(
                Method::GET,
                &self.endpoints.drive_about,
                &[("authorization", &auth), ("accept", "application/json")],
                Vec::new(),
            )
            .await
            .ok()?;
        if res.status != 200 {
            return None;
        }
        let v: Value = serde_json::from_slice(&res.body).ok()?;
        v.pointer("/user/emailAddress")
            .and_then(Value::as_str)
            .filter(|e| e.len() <= 254 && e.contains('@') && !e.chars().any(char::is_control))
            .map(str::to_string)
    }

    fn refused(e: RefreshError) -> ApiError {
        match e {
            RefreshError::Rejected(m) => ApiError::bad_request(m),
            RefreshError::Failed(m) => ApiError::new(http::StatusCode::BAD_GATEWAY, m),
        }
    }

    /// A new sign-in: kept only once Google has accepted it (one refresh), and only if it can do
    /// something here (Drive or Colab). A service with no sign-in yet gets this one.
    pub async fn add(&self, input: SigninInput) -> ApiResult<Value> {
        let token = input.token.as_deref().unwrap_or("");
        let (refresh_token, client_id, client_secret) = Self::signin(&input, token)?;
        let r = self
            .refresh(&client_id, &client_secret, &refresh_token)
            .await
            .map_err(Self::refused)?;
        let drive = oauth::drive_access(&r.scope);
        if drive.is_none() && !oauth::colab_access(&r.scope) {
            return Err(ApiError::bad_request(format!(
                "Google accepted it, but it allows neither Drive nor Colab (its scopes: {})",
                if r.scope.is_empty() {
                    "none said".to_string()
                } else {
                    r.scope.join(", ")
                }
            )));
        }
        let email = match drive {
            Some(_) => self.drive_email(&r.access_token).await,
            None => None,
        };
        let now = jardin_core::time::now();
        let label = input
            .label
            .as_deref()
            .map(label_of)
            .filter(|l| !l.is_empty())
            .or_else(|| email.clone())
            .unwrap_or_else(|| "Google sign-in".into());
        let cred = Credential {
            id: jardin_core::ids::new_id(),
            label,
            client_id,
            client_secret,
            refresh_token: r.refresh_token.clone().unwrap_or(refresh_token),
            scopes: r.scope.clone(),
            email,
            status: "ok".into(),
            detail: None,
            created: now,
            updated: now,
            checked_at: Some(now),
            used_at: None,
        };
        store::insert(&self.db, &cred)?;
        self.cache.lock().await.insert(
            cred.id.clone(),
            Cached {
                token: r.access_token,
                expires_at: now + r.expires_in,
                scopes: r.scope,
            },
        );
        let mut u = self.uses();
        if u.drive.is_none() && cred.drive().is_some() {
            u.drive = Some(cred.id.clone());
        }
        if u.colab.is_none() && cred.colab() {
            u.colab = Some(cred.id.clone());
        }
        self.db.kv_set(USE_KEY, &u)?;
        tracing::info!(credential = %cred.id, scopes = %cred.scopes.join(" "), "google: sign-in added");
        self.notify();
        Ok(cred.to_json())
    }

    /// Renames a sign-in, or gives it a new token (and client): kept only once Google accepts it.
    pub async fn update(&self, id: &str, input: SigninInput) -> ApiResult<Value> {
        let mut cred = store::get(&self.db, id)?;
        let now = jardin_core::time::now();
        let new_token = input.token.as_deref().is_some_and(|t| !t.trim().is_empty());
        let new_client = input
            .client_id
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty());
        if new_token || new_client {
            let mut cache = self.cache.lock().await;
            let (refresh_token, client_id, client_secret) = if new_token {
                Self::signin(&input, input.token.as_deref().unwrap_or(""))?
            } else {
                // A new client for the same refresh token.
                let secret = input
                    .client_secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(Secret::new)
                    .ok_or_else(|| ApiError::bad_request("Enter the client secret too"))?;
                let cid = input.client_id.as_deref().unwrap_or("").trim().to_string();
                oauth::check_client_id(&cid)?;
                oauth::check_client_secret(secret.expose())?;
                (cred.refresh_token.clone(), cid, secret)
            };
            let r = self
                .refresh(&client_id, &client_secret, &refresh_token)
                .await
                .map_err(Self::refused)?;
            if oauth::drive_access(&r.scope).is_none() && !oauth::colab_access(&r.scope) {
                return Err(ApiError::bad_request(
                    "Google accepted it, but it allows neither Drive nor Colab",
                ));
            }
            if oauth::drive_access(&r.scope).is_some() {
                cred.email = self.drive_email(&r.access_token).await.or(cred.email);
            }
            cred.client_id = client_id;
            cred.client_secret = client_secret;
            cred.refresh_token = r.refresh_token.clone().unwrap_or(refresh_token);
            cred.scopes = r.scope.clone();
            cred.status = "ok".into();
            cred.detail = None;
            cred.checked_at = Some(now);
            cache.insert(
                cred.id.clone(),
                Cached {
                    token: r.access_token,
                    expires_at: now + r.expires_in,
                    scopes: r.scope,
                },
            );
        }
        if let Some(l) = input.label.as_deref() {
            let l = label_of(l);
            if !l.is_empty() {
                cred.label = l;
            }
        }
        cred.updated = now;
        store::save(&self.db, &cred)?;
        if new_token || new_client {
            tracing::info!(credential = %cred.id, "google: sign-in replaced");
        }
        self.notify();
        Ok(cred.to_json())
    }

    /// Forgets a sign-in here (and takes it off the services that used it). It isn't revoked
    /// at Google: rclone, or whatever else it came from, keeps working with it.
    pub async fn remove(&self, id: &str) -> ApiResult<()> {
        let mut cache = self.cache.lock().await;
        store::delete(&self.db, id)?;
        cache.remove(id);
        drop(cache);
        let mut u = self.uses();
        if u.drive.as_deref() == Some(id) {
            u.drive = None;
        }
        if u.colab.as_deref() == Some(id) {
            u.colab = None;
        }
        self.db.kv_set(USE_KEY, &u)?;
        tracing::info!(credential = id, "google: sign-in removed");
        self.notify();
        Ok(())
    }

    /// Asks Google again now (a fresh access token), and says how the sign-in is.
    pub async fn check(&self, id: &str) -> ApiResult<Value> {
        {
            let mut cache = self.cache.lock().await;
            cache.remove(id);
        }
        let r = self.token_of(id, MIN_VALID_SECS, true).await;
        let cred = store::get(&self.db, id)?;
        if cred.drive().is_some() && cred.email.is_none() {
            if let Ok(t) = &r {
                if let Some(e) = self.drive_email(&t.token).await {
                    let mut c = cred.clone();
                    c.email = Some(e);
                    store::save(&self.db, &c)?;
                    self.notify();
                    return Ok(c.to_json());
                }
            }
        }
        r?;
        Ok(cred.to_json())
    }

    pub fn set_use(&self, patch: &Value) -> ApiResult<Value> {
        let mut u = self.uses();
        for service in Service::ALL {
            let Some(v) = patch.get(service.as_str()) else {
                continue;
            };
            let id = match v {
                Value::Null => None,
                Value::String(s) if s.is_empty() => None,
                Value::String(s) => {
                    let c = store::get(&self.db, s)?;
                    if !service.fits(&c) {
                        return Err(ApiError::bad_request(format!(
                            "{} doesn't allow {}",
                            c.label,
                            service.name()
                        )));
                    }
                    Some(c.id)
                }
                _ => {
                    return Err(ApiError::bad_request(format!(
                        "{} is a sign-in's id, or null",
                        service.as_str()
                    )));
                }
            };
            match service {
                Service::Drive => u.drive = id,
                Service::Colab => u.colab = id,
            }
        }
        for (k, slot) in [("pi_drive", &mut u.pi_drive), ("pi_colab", &mut u.pi_colab)] {
            if let Some(v) = patch.get(k) {
                *slot = v
                    .as_bool()
                    .ok_or_else(|| ApiError::bad_request(format!("{k} is true or false")))?;
            }
        }
        self.db.kv_set(USE_KEY, &u)?;
        self.notify();
        self.overview()
    }

    // ------------------------------------------------------------ access tokens

    /// An access token of a sign-in with at least `min_valid` seconds left: the one in memory,
    /// or a new one from Google. A sign-in Google has rejected isn't tried again until it gets a
    /// new token or you check it (`force`).
    async fn token_of(&self, id: &str, min_valid: f64, force: bool) -> ApiResult<AccessToken> {
        let mut cache = self.cache.lock().await;
        let now = jardin_core::time::now();
        if let Some(c) = cache.get(id) {
            if c.expires_at - now >= min_valid {
                store::touch_used(&self.db, id, now);
                return Ok(AccessToken {
                    token: c.token.clone(),
                    expires_at: c.expires_at,
                    scopes: c.scopes.clone(),
                    credential: id.to_string(),
                });
            }
        }
        let mut cred = store::get(&self.db, id)?;
        if cred.status == "reconnect" && !force {
            return Err(ApiError::bad_request(format!(
                "Google no longer accepts the sign-in {}: connect it again (Settings › Accounts › Google)",
                cred.label
            )));
        }
        let was = (cred.status.clone(), cred.detail.clone());
        let r = self
            .refresh(&cred.client_id, &cred.client_secret, &cred.refresh_token)
            .await;
        cred.checked_at = Some(now);
        let out = match r {
            Ok(r) => {
                if !r.scope.is_empty() {
                    cred.scopes = r.scope.clone();
                }
                if let Some(rt) = r.refresh_token {
                    cred.refresh_token = rt;
                }
                cred.status = "ok".into();
                cred.detail = None;
                cred.used_at = Some(now);
                let t = AccessToken {
                    token: r.access_token.clone(),
                    expires_at: now + r.expires_in,
                    scopes: cred.scopes.clone(),
                    credential: id.to_string(),
                };
                cache.insert(
                    id.to_string(),
                    Cached {
                        token: r.access_token,
                        expires_at: t.expires_at,
                        scopes: t.scopes.clone(),
                    },
                );
                Ok(t)
            }
            Err(e) => {
                cache.remove(id);
                if let RefreshError::Rejected(m) = &e {
                    cred.status = "reconnect".into();
                    cred.detail = Some(m.clone());
                    tracing::warn!(credential = id, "google: the sign-in was rejected");
                } else {
                    tracing::warn!(
                        credential = id,
                        error = e.message(),
                        "google: refresh failed"
                    );
                }
                Err(Self::refused(e))
            }
        };
        store::save(&self.db, &cred)?;
        drop(cache);
        if (cred.status.clone(), cred.detail.clone()) != was {
            self.notify();
        }
        out
    }

    /// An access token of a sign-in, for you (Settings' Access token button).
    pub async fn access_token(&self, id: &str) -> ApiResult<AccessToken> {
        let t = self.token_of(id, MIN_VALID_SECS, false).await?;
        tracing::info!(credential = id, "google: access token given to you");
        Ok(t)
    }

    /// An access token for a service, from the sign-in it uses (a session's token socket).
    pub async fn token_for(&self, service: Service) -> ApiResult<AccessToken> {
        let c = self.chosen(service).ok_or_else(|| {
            ApiError::new(
                http::StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "No Google sign-in is chosen for {} (Settings › Accounts › Google in Jardin)",
                    service.name()
                ),
            )
        })?;
        self.token_of(&c.id, MIN_VALID_SECS, false).await
    }
}
