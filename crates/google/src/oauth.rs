//! Google OAuth, as far as this server needs it: reading the sign-in you paste in the UI,
//! the refresh request, what Google answers, and what a sign-in's scopes allow.
//!
//! What you paste (Settings › Accounts › Google) is one of:
//!
//! - the token rclone prints or keeps: `{"access_token": ..., "refresh_token": ..., "expiry": ...}`
//!   (`rclone authorize "drive"`, or `token = {...}` of a remote);
//! - a whole rclone remote, as `rclone config show <remote>` prints it (its `client_id`,
//!   `client_secret` and `token`);
//! - an `authorized_user` JSON (gcloud's application default credentials, agy-example-flake's
//!   colab-login): its `client_id`, `client_secret` and `refresh_token`;
//! - the refresh token alone.
//!
//! Only the refresh token and the OAuth client are kept; an access token in what you pasted is
//! dropped (the server makes its own when one is needed).

use std::collections::BTreeSet;

use jardin_core::{ApiError, ApiResult};
use serde_json::Value;

use crate::secret::Secret;

/// Google's token endpoint.
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

/// rclone's own OAuth client for Google Drive, used when what you paste names no client (as
/// rclone does when a remote has no `client_id`): a refresh token works only with the client it
/// was issued to. This is an "installed application" client, published in rclone's source
/// (backend/drive/drive.go); Google doesn't treat such a client secret as confidential.
pub const RCLONE_CLIENT_ID: &str = "202264815644.apps.googleusercontent.com";
pub const RCLONE_CLIENT_SECRET: &str = "X4Z3ca8xfWDb1Voo-F9a7ZxJ";

/// The longest sign-in accepted from the UI (an rclone remote is well under 4 KB).
pub const MAX_INPUT: usize = 16 * 1024;

/// What was read from a pasted sign-in.
#[derive(Debug, Default)]
pub struct Parsed {
    pub refresh_token: Secret,
    pub client_id: Option<String>,
    pub client_secret: Option<Secret>,
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::bad_request(msg)
}

/// A value that may go into a request to Google: printable ASCII, no spaces, of a sane length.
fn token_like(s: &str, what: &str, max: usize) -> ApiResult<()> {
    if s.is_empty() {
        return Err(bad(format!("The {what} is empty")));
    }
    if s.len() > max || !s.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(bad(format!(
            "That doesn't look like a {what}: expected up to {max} characters, no spaces"
        )));
    }
    Ok(())
}

pub fn check_client_id(s: &str) -> ApiResult<()> {
    token_like(s, "client ID", 256)
}

pub fn check_client_secret(s: &str) -> ApiResult<()> {
    token_like(s, "client secret", 256)
}

/// Reads a pasted sign-in (see the module's documentation).
pub fn parse_signin(input: &str) -> ApiResult<Parsed> {
    let text = input.trim();
    if text.is_empty() {
        return Err(bad(
            "Paste the token: what `rclone authorize \"drive\"` prints, an rclone remote, or a refresh token",
        ));
    }
    if text.len() > MAX_INPUT {
        return Err(bad("That's too long for a sign-in"));
    }
    let parsed = if text.starts_with('{') {
        let v: Value =
            serde_json::from_str(text).map_err(|e| bad(format!("That isn't valid JSON: {e}")))?;
        from_json(&v)?
    } else if text.lines().any(|l| l.trim_start().starts_with("token")) && text.contains('=') {
        from_rclone_remote(text)?
    } else {
        Parsed {
            refresh_token: Secret::new(text),
            ..Default::default()
        }
    };
    token_like(parsed.refresh_token.expose(), "refresh token", 2048)?;
    if let Some(c) = &parsed.client_id {
        check_client_id(c)?;
    }
    if let Some(c) = &parsed.client_secret {
        check_client_secret(c.expose())?;
    }
    Ok(parsed)
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn from_json(v: &Value) -> ApiResult<Parsed> {
    // rclone's `rclone config dump` nests remotes by name: one remote with a token is accepted.
    if v.get("refresh_token").is_none() && v.get("token").is_none() {
        if let Some(o) = v.as_object() {
            let remotes: Vec<&Value> = o.values().filter(|r| r.get("token").is_some()).collect();
            if remotes.len() == 1 {
                return from_json(remotes[0]);
            }
            if remotes.len() > 1 {
                return Err(bad(
                    "That has several rclone remotes: paste just one (rclone config show <remote>)",
                ));
            }
        }
    }
    // A remote as JSON: its token is a JSON string inside it.
    if let Some(t) = v.get("token") {
        let token: Value = match t {
            Value::String(s) => serde_json::from_str(s)
                .map_err(|e| bad(format!("The remote's token isn't valid JSON: {e}")))?,
            other => other.clone(),
        };
        let mut p = from_json(&token)?;
        p.client_id = p.client_id.or_else(|| str_field(v, "client_id"));
        p.client_secret = p
            .client_secret
            .or_else(|| str_field(v, "client_secret").map(Secret::new));
        return Ok(p);
    }
    let refresh = str_field(v, "refresh_token").ok_or_else(|| {
        bad("There's no refresh_token in that: Jardin needs one to make access tokens")
    })?;
    Ok(Parsed {
        refresh_token: Secret::new(refresh),
        client_id: str_field(v, "client_id"),
        client_secret: str_field(v, "client_secret").map(Secret::new),
    })
}

/// `rclone config show <remote>`: `key = value` lines, perhaps under a `[name]` header.
fn from_rclone_remote(text: &str) -> ApiResult<Parsed> {
    let mut token = None;
    let mut client_id = None;
    let mut client_secret = None;
    let mut remotes = 0;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            remotes += 1;
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "token" => token = Some(v.to_string()),
            "client_id" if !v.is_empty() => client_id = Some(v.to_string()),
            "client_secret" if !v.is_empty() => client_secret = Some(Secret::new(v)),
            _ => {}
        }
    }
    if remotes > 1 {
        return Err(bad(
            "That has several rclone remotes: paste just one (rclone config show <remote>)",
        ));
    }
    let token = token.ok_or_else(|| bad("There's no token = line in that rclone remote"))?;
    let v: Value = serde_json::from_str(&token)
        .map_err(|e| bad(format!("The remote's token isn't valid JSON: {e}")))?;
    let mut p = from_json(&v)?;
    p.client_id = p.client_id.or(client_id);
    p.client_secret = p.client_secret.or(client_secret);
    Ok(p)
}

// ------------------------------------------------------------ what Google answers

/// A successful refresh.
#[derive(Debug)]
pub struct Refreshed {
    pub access_token: Secret,
    /// Seconds from now.
    pub expires_in: f64,
    pub scope: Vec<String>,
    /// A new refresh token, when Google rotates it (it replaces the old one).
    pub refresh_token: Option<Secret>,
}

/// Why a refresh failed.
#[derive(Debug, Clone, PartialEq)]
pub enum RefreshError {
    /// Google won't take this sign-in any more (revoked, expired, or made for another client):
    /// only a new token fixes it.
    Rejected(String),
    /// Google or the network failed this time; trying again later may work.
    Failed(String),
}

impl RefreshError {
    pub fn message(&self) -> &str {
        match self {
            RefreshError::Rejected(m) | RefreshError::Failed(m) => m,
        }
    }
}

/// The token endpoint's answer to a refresh, as status and body. Never echoes the body (it may
/// hold a token), only Google's error code and its description.
pub fn read_refresh(status: u16, body: &[u8]) -> Result<Refreshed, RefreshError> {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    if status == 200 {
        let token = str_field(&v, "access_token").ok_or_else(|| {
            RefreshError::Failed("Google's answer had no access token".to_string())
        })?;
        if token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(RefreshError::Failed(
                "Google's answer had an access token of an unexpected form".to_string(),
            ));
        }
        let expires_in = v
            .get("expires_in")
            .and_then(Value::as_f64)
            .filter(|s| *s > 0.0)
            .unwrap_or(3600.0)
            .min(24.0 * 3600.0);
        let scope = scopes(v.get("scope").and_then(Value::as_str).unwrap_or(""));
        return Ok(Refreshed {
            access_token: Secret::new(token),
            expires_in,
            scope,
            refresh_token: str_field(&v, "refresh_token").map(Secret::new),
        });
    }
    let code = str_field(&v, "error").unwrap_or_default();
    let about: String = str_field(&v, "error_description")
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    let said = if about.is_empty() {
        code.clone()
    } else {
        format!("{code}: {about}")
    };
    match code.as_str() {
        "invalid_grant" => Err(RefreshError::Rejected(format!(
            "Google no longer accepts this sign-in ({said}): connect it again with a new token"
        ))),
        "invalid_client" | "unauthorized_client" => Err(RefreshError::Rejected(format!(
            "Google refused the OAuth client ({said}): a refresh token works only with the client it was made for. If rclone has its own client_id for this remote, enter it and its secret"
        ))),
        _ if status >= 500 || status == 429 => Err(RefreshError::Failed(format!(
            "Google's token service failed ({status}{}); try again",
            if said.is_empty() {
                String::new()
            } else {
                format!(", {said}")
            }
        ))),
        _ => Err(RefreshError::Failed(format!(
            "Google refused the refresh ({status}{})",
            if said.is_empty() {
                String::new()
            } else {
                format!(", {said}")
            }
        ))),
    }
}

/// The form body of a refresh request.
pub fn refresh_form(client_id: &str, client_secret: &Secret, refresh_token: &Secret) -> Vec<u8> {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    let e = |s: &str| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string();
    format!(
        "grant_type=refresh_token&client_id={}&client_secret={}&refresh_token={}",
        e(client_id),
        e(client_secret.expose()),
        e(refresh_token.expose())
    )
    .into_bytes()
}

// ------------------------------------------------------------ scopes

pub const SCOPE_DRIVE: &str = "https://www.googleapis.com/auth/drive";
pub const SCOPE_DRIVE_READONLY: &str = "https://www.googleapis.com/auth/drive.readonly";
pub const SCOPE_DRIVE_FILE: &str = "https://www.googleapis.com/auth/drive.file";
pub const SCOPE_DRIVE_METADATA_READONLY: &str =
    "https://www.googleapis.com/auth/drive.metadata.readonly";
pub const SCOPE_COLAB: &str = "https://www.googleapis.com/auth/colaboratory";

pub fn scopes(s: &str) -> Vec<String> {
    let set: BTreeSet<String> = s.split_whitespace().map(str::to_string).collect();
    set.into_iter().collect()
}

/// What a sign-in may do in Google Drive, by its scopes: the broadest one wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveAccess {
    /// Every file: read, write, delete (`drive`).
    Full,
    /// Only files the OAuth client made or was given (`drive.file`).
    AppFiles,
    /// Read every file (`drive.readonly`).
    ReadOnly,
    /// Names and folders only, no contents (`drive.metadata.readonly`).
    Metadata,
}

impl DriveAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            DriveAccess::Full => "full",
            DriveAccess::AppFiles => "app-files",
            DriveAccess::ReadOnly => "read-only",
            DriveAccess::Metadata => "metadata",
        }
    }

    /// Whether the Drive tools that upload and make folders make sense with it.
    pub fn writes(self) -> bool {
        matches!(self, DriveAccess::Full | DriveAccess::AppFiles)
    }
}

pub fn drive_access(scopes: &[String]) -> Option<DriveAccess> {
    let has = |s: &str| scopes.iter().any(|x| x == s);
    if has(SCOPE_DRIVE) {
        Some(DriveAccess::Full)
    } else if has(SCOPE_DRIVE_FILE) {
        Some(DriveAccess::AppFiles)
    } else if has(SCOPE_DRIVE_READONLY) {
        Some(DriveAccess::ReadOnly)
    } else if has(SCOPE_DRIVE_METADATA_READONLY) {
        Some(DriveAccess::Metadata)
    } else {
        None
    }
}

pub fn colab_access(scopes: &[String]) -> bool {
    scopes.iter().any(|x| x == SCOPE_COLAB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rclone_token() {
        let p = parse_signin(r#" {"access_token":"ya29.a0x","token_type":"Bearer","refresh_token":"1//0gAbC-d_e","expiry":"2026-12-20T21:00:00.0+01:00","expires_in":3599} "#).unwrap();
        assert_eq!(p.refresh_token.expose(), "1//0gAbC-d_e");
        assert!(p.client_id.is_none() && p.client_secret.is_none());
    }

    #[test]
    fn rclone_remote() {
        let p = parse_signin(
            "[gdrive]\ntype = drive\nclient_id = 123-abc.apps.googleusercontent.com\nclient_secret = GOCSPX-xyz\nscope = drive\ntoken = {\"access_token\":\"ya29.x\",\"token_type\":\"Bearer\",\"refresh_token\":\"1//0gR\",\"expiry\":\"2026-12-20T21:00:00Z\"}\nteam_drive = \n",
        )
        .unwrap();
        assert_eq!(p.refresh_token.expose(), "1//0gR");
        assert_eq!(
            p.client_id.as_deref(),
            Some("123-abc.apps.googleusercontent.com")
        );
        assert_eq!(p.client_secret.unwrap().expose(), "GOCSPX-xyz");
        // Without a header, as some versions print it; and with an empty client_id.
        let p = parse_signin("type = drive\nclient_id =\ntoken = {\"refresh_token\":\"1//0gS\"}")
            .unwrap();
        assert_eq!(p.refresh_token.expose(), "1//0gS");
        assert!(p.client_id.is_none());
        assert!(parse_signin("[a]\ntoken = {\"refresh_token\":\"1//x\"}\n[b]\ntoken = {\"refresh_token\":\"1//y\"}").is_err());
    }

    #[test]
    fn rclone_dump_and_authorized_user() {
        let p = parse_signin(r#"{"gdrive": {"type": "drive", "client_id": "c.apps.googleusercontent.com", "client_secret": "s", "token": "{\"refresh_token\":\"1//0gD\"}"}}"#).unwrap();
        assert_eq!(p.refresh_token.expose(), "1//0gD");
        assert_eq!(p.client_id.as_deref(), Some("c.apps.googleusercontent.com"));
        let p = parse_signin(r#"{"type":"authorized_user","client_id":"9.apps.googleusercontent.com","client_secret":"GOCSPX-1","refresh_token":"1//0gU"}"#).unwrap();
        assert_eq!(p.refresh_token.expose(), "1//0gU");
        assert_eq!(p.client_secret.unwrap().expose(), "GOCSPX-1");
    }

    #[test]
    fn bare_and_bad() {
        assert_eq!(
            parse_signin("  1//0gBare  ")
                .unwrap()
                .refresh_token
                .expose(),
            "1//0gBare"
        );
        assert!(parse_signin("").is_err());
        assert!(parse_signin("two words").is_err());
        assert!(parse_signin(r#"{"access_token":"ya29.only"}"#).is_err());
        assert!(parse_signin("{not json").is_err());
        assert!(parse_signin(&"x".repeat(MAX_INPUT + 1)).is_err());
        assert!(parse_signin(r#"{"refresh_token":"1//x","client_id":"has space"}"#).is_err());
    }

    #[test]
    fn answers() {
        let ok = read_refresh(
            200,
            br#"{"access_token":"ya29.new","expires_in":3599,"scope":"https://www.googleapis.com/auth/drive https://www.googleapis.com/auth/drive","token_type":"Bearer"}"#,
        )
        .unwrap();
        assert_eq!(ok.access_token.expose(), "ya29.new");
        assert_eq!(ok.scope, vec![SCOPE_DRIVE.to_string()]);
        assert!(ok.refresh_token.is_none());
        assert!(matches!(
            read_refresh(400, br#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#),
            Err(RefreshError::Rejected(m)) if m.contains("expired or revoked")
        ));
        assert!(matches!(
            read_refresh(401, br#"{"error":"invalid_client"}"#),
            Err(RefreshError::Rejected(_))
        ));
        assert!(matches!(
            read_refresh(503, b"<html>"),
            Err(RefreshError::Failed(_))
        ));
        assert!(read_refresh(200, br#"{"token_type":"Bearer"}"#).is_err());
    }

    #[test]
    fn access() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            drive_access(&s(&[SCOPE_DRIVE_READONLY, SCOPE_DRIVE])),
            Some(DriveAccess::Full)
        );
        assert_eq!(
            drive_access(&s(&[SCOPE_DRIVE_READONLY])),
            Some(DriveAccess::ReadOnly)
        );
        assert_eq!(drive_access(&s(&[SCOPE_COLAB])), None);
        assert!(colab_access(&s(&[SCOPE_COLAB])));
        assert!(!DriveAccess::ReadOnly.writes());
    }

    #[test]
    fn form_is_encoded() {
        let f = refresh_form("id.apps", &Secret::new("s&x=1"), &Secret::new("1//0g+/"));
        let f = String::from_utf8(f).unwrap();
        assert!(f.contains("client_secret=s%26x%3D1"));
        assert!(f.contains("refresh_token=1%2F%2F0g%2B%2F"));
    }
}
