//! The connected GitHub account: the OAuth App's sign-in, the token it leaves on the server, and
//! the few REST calls Jardin makes with it (pull requests; the rest is plain git in [`crate::git`]).

use std::sync::Arc;
use std::time::Duration;

use jardin_core::events::UiHub;
use jardin_core::{ApiError, ApiResult};
use jardin_store::Db;
use serde_json::{Value, json};

use crate::store;

/// GitHub's endpoints (overridable for tests).
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub authorize: String,
    pub token: String,
    pub api: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            authorize: "https://github.com/login/oauth/authorize".into(),
            token: "https://github.com/login/oauth/access_token".into(),
            api: "https://api.github.com".into(),
        }
    }
}

impl Endpoints {
    pub fn from_env() -> Self {
        let d = Self::default();
        Self {
            authorize: std::env::var("JARDIN_GITHUB_AUTHORIZE").unwrap_or(d.authorize),
            token: std::env::var("JARDIN_GITHUB_TOKEN_URL").unwrap_or(d.token),
            api: std::env::var("JARDIN_GITHUB_API").unwrap_or(d.api),
        }
    }
}

pub struct Github {
    db: Db,
    ui: UiHub,
    http: reqwest::Client,
    endpoints: Endpoints,
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::bad_request(msg)
}

impl Github {
    pub fn new(db: Db, ui: UiHub) -> anyhow::Result<Arc<Self>> {
        Self::with_endpoints(db, ui, Endpoints::from_env())
    }

    pub fn with_endpoints(db: Db, ui: UiHub, endpoints: Endpoints) -> anyhow::Result<Arc<Self>> {
        store::migrate(&db)?;
        // reqwest is built without a TLS provider; use the same ring provider as the rest of
        // Jardin (and not aws-lc-rs, whose C build is a problem in Nix).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .user_agent("jardin")
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Arc::new(Self {
            db,
            ui,
            http,
            endpoints,
        }))
    }

    /// What the UI sees: never the client secret or the token.
    pub fn overview(&self) -> Value {
        let client_id = store::config_get(&self.db, "client_id")
            .ok()
            .flatten()
            .unwrap_or_default();
        let has_secret = store::config_get(&self.db, "client_secret")
            .ok()
            .flatten()
            .is_some_and(|s| !s.is_empty());
        let acct = store::account(&self.db).ok().flatten();
        json!({
            "configured": !client_id.is_empty() && has_secret,
            "client_id": client_id,
            "connected": acct.is_some(),
            "login": acct.as_ref().map(|a| a.login.clone()),
            "avatar": acct.as_ref().and_then(|a| a.avatar.clone()),
            "scopes": acct.as_ref().map(|a| a.scopes.split_whitespace().map(str::to_string).collect::<Vec<_>>()).unwrap_or_default(),
            "connected_at": acct.as_ref().map(|a| a.updated),
        })
    }

    /// Saves the OAuth App's client id and secret. An empty secret keeps the stored one (so the
    /// id alone can be changed).
    pub fn set_client(&self, client_id: &str, client_secret: &str) -> ApiResult<Value> {
        let id = client_id.trim();
        if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(bad(
                "That doesn't look like a GitHub OAuth App's Client ID (letters and digits, no spaces)",
            ));
        }
        let given = client_secret.trim();
        let secret = if given.is_empty() {
            store::config_get(&self.db, "client_secret")?
                .filter(|s| !s.is_empty())
                .ok_or_else(|| bad("Give the OAuth App's Client secret too"))?
        } else {
            if given.len() > 256 || !given.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(bad(
                    "That doesn't look like a GitHub OAuth App's Client secret",
                ));
            }
            given.to_string()
        };
        store::config_set(&self.db, "client_id", id)?;
        store::config_set(&self.db, "client_secret", &secret)?;
        Ok(self.overview())
    }

    fn client(&self) -> ApiResult<(String, String)> {
        let id = store::config_get(&self.db, "client_id")?
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                bad("No GitHub OAuth App is set up yet: paste its Client ID and Client secret in Settings › Code › GitHub")
            })?;
        let secret = store::config_get(&self.db, "client_secret")?
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                bad("The GitHub OAuth App's Client secret is missing: enter it in Settings › Code › GitHub")
            })?;
        Ok((id, secret))
    }

    /// The URL to send the browser (a little window) to, for this redirect URI. One use.
    pub fn connect_url(&self, redirect_uri: &str) -> ApiResult<Value> {
        if redirect_uri.len() > 500
            || !(redirect_uri.starts_with("https://") || redirect_uri.starts_with("http://"))
            || redirect_uri
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b < 0x20)
        {
            return Err(bad("That isn't a redirect URL"));
        }
        let (id, _) = self.client()?;
        let state = jardin_core::ids::token_hex(16);
        let now = jardin_core::time::now();
        store::state_put(&self.db, &state, redirect_uri, now)?;
        let mut url = reqwest::Url::parse(&self.endpoints.authorize)
            .map_err(|e| ApiError::internal(format!("bad authorize URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("client_id", &id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", "repo")
            .append_pair("state", &state);
        Ok(json!({"url": url.to_string()}))
    }

    /// The OAuth callback: exchanges the code for a token, checks who it is, keeps it.
    pub async fn callback(&self, code: &str, state: &str) -> ApiResult<Value> {
        let redirect_uri = store::state_take(&self.db, state.trim())?
            .ok_or_else(|| bad("This GitHub sign-in wasn't started here, or took too long: press Connect again"))?;
        let code = code.trim();
        if code.is_empty() {
            return Err(bad("GitHub didn't send a code: try Connect again"));
        }
        let (id, secret) = self.client()?;
        let resp = self
            .http
            .post(&self.endpoints.token)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(encode_pairs(&[
                ("client_id", id.as_str()),
                ("client_secret", secret.as_str()),
                ("code", code),
                ("redirect_uri", redirect_uri.as_str()),
            ]))
            .send()
            .await
            .map_err(|e| bad(format!("Couldn't reach GitHub: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if let Some(err) = v.get("error").and_then(Value::as_str) {
            let what = v
                .get("error_description")
                .and_then(Value::as_str)
                .unwrap_or(err);
            return Err(bad(format!("GitHub refused the sign-in: {what}")));
        }
        if !status.is_success() {
            return Err(bad(format!(
                "GitHub refused the sign-in (HTTP {})",
                status.as_u16()
            )));
        }
        let token = v
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad("GitHub didn't return an access token"))?
            .to_string();
        let scope = v
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let now = jardin_core::time::now();
        let tokens = store::Tokens {
            token,
            refresh_token: v
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            token_expires_at: expiry_after(&v, "expires_in", now),
            refresh_expires_at: expiry_after(&v, "refresh_token_expires_in", now),
        };
        let token = tokens.token.clone();
        let resp = self
            .http
            .get(format!("{}/user", self.endpoints.api.trim_end_matches('/')))
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "jardin")
            .send()
            .await
            .map_err(|e| bad(format!("Couldn't reach GitHub: {e}")))?;
        let status = resp.status();
        let u: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            return Err(bad("GitHub didn't say which account this is"));
        }
        let login = u
            .get("login")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad("GitHub didn't say which account this is"))?;
        let avatar = u.get("avatar_url").and_then(Value::as_str);
        store::save_account(&self.db, login, avatar, &scope, &tokens, now)?;
        let overview = self.overview();
        self.ui.send(json!({"type": "github", "github": overview}));
        tracing::info!(login, "GitHub connected");
        Ok(overview)
    }

    pub fn disconnect(&self) -> ApiResult<Value> {
        store::delete_account(&self.db)?;
        let overview = self.overview();
        self.ui.send(json!({"type": "github", "github": overview}));
        Ok(overview)
    }

    /// OAuth token for server operations and the opted-in session's git credential helper,
    /// refreshed with the stored refresh token when it has expired (or is about to).
    pub async fn token(&self) -> ApiResult<String> {
        let acct = store::account(&self.db)?
            .filter(|a| !a.token.is_empty())
            .ok_or_else(|| {
                bad("GitHub isn't connected: connect it in Jardin (Settings › Code › GitHub)")
            })?;
        self.access_token(&acct, false).await
    }

    async fn access_token(&self, acct: &store::Account, force: bool) -> ApiResult<String> {
        let now = jardin_core::time::now();
        let expiring = acct
            .token_expires_at
            .is_some_and(|expires| expires <= now + 60.0);
        if !force && !expiring {
            return Ok(acct.token.clone());
        }
        Ok(self.refresh(acct).await?.token)
    }

    async fn refresh(&self, acct: &store::Account) -> ApiResult<store::Tokens> {
        let now = jardin_core::time::now();
        if acct.refresh_token.is_empty()
            || acct
                .refresh_expires_at
                .is_some_and(|expires| expires <= now)
        {
            return Err(ApiError::unauthorized(
                "The GitHub sign-in has expired: reconnect it in Settings › Code › GitHub",
            ));
        }
        let (id, secret) = self.client()?;
        let resp = self
            .http
            .post(&self.endpoints.token)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(encode_pairs(&[
                ("client_id", id.as_str()),
                ("client_secret", secret.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", acct.refresh_token.as_str()),
            ]))
            .send()
            .await
            .map_err(|e| bad(format!("Couldn't reach GitHub: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let token = v
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let (Some(token), true) = (token, status.is_success()) else {
            let what = v
                .get("error_description")
                .and_then(Value::as_str)
                .or_else(|| v.get("error").and_then(Value::as_str))
                .or_else(|| v.get("message").and_then(Value::as_str))
                .unwrap_or("GitHub refused the refresh");
            return Err(ApiError::unauthorized(format!(
                "The GitHub sign-in couldn't be refreshed ({what}): reconnect it in Settings › Code › GitHub"
            )));
        };
        let tokens = store::Tokens {
            token,
            refresh_token: v
                .get("refresh_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| acct.refresh_token.clone()),
            token_expires_at: expiry_after(&v, "expires_in", now),
            refresh_expires_at: expiry_after(&v, "refresh_token_expires_in", now)
                .or(acct.refresh_expires_at),
        };
        store::update_tokens(&self.db, &tokens)?;
        tracing::info!("GitHub token refreshed");
        Ok(tokens)
    }

    /// The stored token, without network access (used where an async refresh can't run; skip
    /// fetching from GitHub when it has expired).
    pub fn token_opt(&self) -> Option<String> {
        let acct = store::account(&self.db).ok().flatten()?;
        if acct.token.is_empty() {
            return None;
        }
        if acct
            .token_expires_at
            .is_some_and(|expires| expires <= jardin_core::time::now())
        {
            return None;
        }
        Some(acct.token)
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> ApiResult<Value> {
        let acct = store::account(&self.db)?
            .filter(|a| !a.token.is_empty())
            .ok_or_else(|| {
                bad("GitHub isn't connected: connect it in Jardin (Settings › Code › GitHub)")
            })?;
        let mut token = self.access_token(&acct, false).await?;
        let mut url = format!("{}{}", self.endpoints.api.trim_end_matches('/'), path);
        if !query.is_empty() {
            let pairs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
            url.push('?');
            url.push_str(&encode_pairs(&pairs));
        }
        let mut retried = false;
        loop {
            let mut rb = self
                .http
                .request(method.clone(), &url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28")
                .header("User-Agent", "jardin");
            if let Some(b) = &body {
                rb = rb.json(b);
            }
            let resp = rb
                .send()
                .await
                .map_err(|e| bad(format!("Couldn't reach GitHub: {e}")))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if status.is_success() {
                if !v.is_object() && !v.is_array() {
                    return Err(bad("GitHub returned an invalid response"));
                }
                return Ok(v);
            }
            if status.as_u16() == 401 && !retried {
                let has_refresh = !acct.refresh_token.is_empty()
                    && !acct
                        .refresh_expires_at
                        .is_some_and(|expires| expires <= jardin_core::time::now());
                if has_refresh {
                    token = self.access_token(&acct, true).await?;
                    retried = true;
                    continue;
                }
            }
            let msg = v
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    let t = text.trim();
                    (!t.is_empty()).then(|| t.chars().take(300).collect())
                })
                .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
            if status.as_u16() == 401 {
                return Err(ApiError::unauthorized(
                    "GitHub no longer accepts the connected account: reconnect it in Settings › Code › GitHub",
                ));
            }
            let reasons: Vec<_> = v["errors"].as_array().into_iter().flatten()
                .filter_map(|e| e.as_str().or_else(|| e["message"].as_str()))
                .take(3).collect();
            let detail = if reasons.is_empty() { msg } else { format!("{msg}: {}", reasons.join("; ")) };
            return Err(bad(format!("GitHub: {detail}")));
        }
    }

    /// The pull requests of a repository (all states, newest first), optionally only one head
    /// branch (`head=owner:branch`). Without a head filter, reads every page GitHub returns
    /// (up to 1,000 PRs) so `pr status` can show all of them.
    pub async fn list_prs(&self, slug: &str, head_branch: Option<&str>) -> ApiResult<Vec<Value>> {
        let owner = split_slug(slug)?.0;
        let mut out = Vec::new();
        let pages = if head_branch.is_some() { 1 } else { 10 };
        for page in 1..=pages {
            let mut query = vec![
                ("state", "all".to_string()),
                ("per_page", "100".to_string()),
                ("page", page.to_string()),
            ];
            if let Some(b) = head_branch {
                query.push(("head", format!("{owner}:{b}")));
            }
            let v = self
                .call(
                    reqwest::Method::GET,
                    &format!("/repos/{slug}/pulls"),
                    &query,
                    None,
                )
                .await?;
            let arr = v.as_array().cloned().unwrap_or_default();
            let n = arr.len();
            out.extend(arr.iter().map(|x| normalize_pr(slug, x)));
            if head_branch.is_some() || n < 100 {
                break;
            }
        }
        Ok(out)
    }

    /// Opens a pull request from `branch` into `into`, or updates the open one for `branch`.
    pub async fn create_or_update_pr(
        &self,
        slug: &str,
        branch: &str,
        into: &str,
        title: &str,
        body: &str,
    ) -> ApiResult<Value> {
        let owner = split_slug(slug)?.0;
        let open = self
            .call(
                reqwest::Method::GET,
                &format!("/repos/{slug}/pulls"),
                &[
                    ("state", "open".to_string()),
                    ("head", format!("{owner}:{branch}")),
                ],
                None,
            )
            .await?;
        if let Some(pr) = open.as_array().and_then(|a| a.first()) {
            let number = pr.get("number").and_then(Value::as_i64).unwrap_or(0);
            if number > 0 {
                let v = self
                    .call(
                        reqwest::Method::PATCH,
                        &format!("/repos/{slug}/pulls/{number}"),
                        &[],
                        Some(json!({"title": title, "body": body, "base": into})),
                    )
                    .await?;
                return Ok(normalize_pr(slug, &v));
            }
        }
        let res = self
            .call(
                reqwest::Method::POST,
                &format!("/repos/{slug}/pulls"),
                &[],
                Some(json!({"title": title, "body": body, "head": branch, "base": into})),
            )
            .await;
        match res {
            Ok(v) => Ok(normalize_pr(slug, &v)),
            Err(e) => {
                let status = e.status;
                let d = e.detail;
                if d.contains("No commits between")
                    || d.contains("head invalid")
                    || d.contains("not all refs are readable")
                {
                    Err(ApiError::bad_request(format!(
                        "The branch {branch} isn't on GitHub with commits to open a pull request from yet: push it first (git push origin {branch})"
                    )))
                } else {
                    Err(ApiError::new(status, d))
                }
            }
        }
    }

    /// One pull request, as GitHub has it.
    pub async fn get_pr(&self, slug: &str, number: i64) -> ApiResult<Value> {
        self.call(
            reqwest::Method::GET,
            &format!("/repos/{slug}/pulls/{number}"),
            &[],
            None,
        )
        .await
    }

    /// Closes a pull request, and returns it.
    pub async fn close_pr(&self, slug: &str, number: i64) -> ApiResult<Value> {
        let v = self
            .call(
                reqwest::Method::PATCH,
                &format!("/repos/{slug}/pulls/{number}"),
                &[],
                Some(json!({"state": "closed"})),
            )
            .await?;
        Ok(normalize_pr(slug, &v))
    }

    /// Merges a pull request (a merge commit, as GitHub's Merge button does), and returns it.
    pub async fn merge_pr(&self, slug: &str, number: i64, sha: &str) -> ApiResult<Value> {
        let result = self.call(
            reqwest::Method::PUT,
            &format!("/repos/{slug}/pulls/{number}/merge"),
            &[],
            Some(json!({"merge_method": "merge", "sha": sha})),
        )
        .await?;
        if result["merged"] != true {
            return Err(bad("GitHub did not confirm the merge. Check pr status."));
        }
        let pr = self.get_pr(slug, number).await?;
        Ok(normalize_pr(slug, &pr))
    }
}

fn expiry_after(v: &Value, key: &str, now: f64) -> Option<f64> {
    let secs = v.get(key).and_then(|x| x.as_f64()).filter(|s| *s > 0.0)?;
    Some(now + secs)
}

fn encode_pairs(pairs: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://jardin.invalid/").expect("a fixed URL parses");
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap_or("").to_string()
}

fn split_slug(slug: &str) -> ApiResult<(&str, &str)> {
    slug.split_once('/')
        .ok_or_else(|| bad(format!("Not a GitHub repository: {slug}")))
}

/// A pull request as the session's `pr status` shows it.
pub fn normalize_pr(repo: &str, v: &Value) -> Value {
    let merged = v.get("merged").and_then(Value::as_bool).unwrap_or(false)
        || v.get("merged_at").is_some_and(|x| !x.is_null());
    let state = if merged {
        "merged"
    } else {
        v.get("state").and_then(Value::as_str).unwrap_or("open")
    };
    json!({
        "repo": repo,
        "number": v.get("number").cloned().unwrap_or(Value::Null),
        "title": v.get("title").cloned().unwrap_or(Value::Null),
        "state": state,
        "url": v.get("html_url").cloned().unwrap_or(Value::Null),
        "source": v.pointer("/head/ref").cloned().unwrap_or(Value::Null),
        "target": v.pointer("/base/ref").cloned().unwrap_or(Value::Null),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_never_has_secrets() {
        let db = Db::open(&tempfile::tempdir().unwrap().path().join("s.db")).unwrap();
        let g = Github::with_endpoints(db, UiHub::new(), Endpoints::default()).unwrap();
        let o = g.overview();
        assert_eq!(o["configured"], false);
        assert_eq!(o["connected"], false);
        g.set_client("Iv1.abc123", "secret-xyz").unwrap();
        let o = g.overview();
        assert_eq!(o["configured"], true);
        assert_eq!(o["client_id"], "Iv1.abc123");
        assert!(!o.to_string().contains("secret-xyz"), "{o}");
        // A cached failed sign-in isn't a real one.
        let u = g.connect_url("https://example.com/studio/api/github/callback").unwrap();
        let url = u["url"].as_str().unwrap();
        assert!(url.starts_with("https://github.com/login/oauth/authorize?"));
        assert!(url.contains("scope=repo"), "{url}");
        assert!(url.contains("state="), "{url}");
        assert!(g.connect_url("file:///etc/passwd").is_err());
        assert!(g.connect_url("https://example.com/\n").is_err());
        // Changing the id keeps the secret; clearing it isn't allowed.
        assert!(g.set_client("Iv1.abc123", "").is_ok());
        assert!(g.set_client("", "x").is_err());
    }
}
