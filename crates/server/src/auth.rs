//! Who may use the server.
//!
//! The old server trusted anything that reached 127.0.0.1:8787 and sent no `Origin` header, so
//! any program on this computer could drive it, including a sandboxed agent whose way out
//! reached localhost (agy's guard forwarded it; pi and the chat model's shell sandbox in "Full"
//! network mode share this computer's network). Now every request needs one of:
//!
//! - the **session cookie**, set when a browser opens the sign-in link the server prints at
//!   start (`/?key=...`) or pastes the key on the sign-in page; HttpOnly and SameSite=Strict, so
//!   other sites' pages can't send or read it;
//! - `Authorization: Bearer <key>`, for your own scripts and the tests;
//! - for the extension's WebSocket only, the **bridge token**, which the server puts in the app
//!   page of a signed-in browser for the extension to pick up (pairing).
//!
//! All are derived from one secret in the data folder (`secret`, 0600), which no sandbox mounts.
//! On top of that, as before: the Host header must name this computer (no DNS rebinding), an
//! `Origin` must be this app's, and a browser's `Sec-Fetch-Site` must say same-origin.

use std::path::Path;

use axum::http::{HeaderMap, HeaderValue, header};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

pub const COOKIE: &str = "jardin";
pub const ALLOWED_HOSTS: &[&str] = &["127.0.0.1", "localhost", "[::1]"];

#[derive(Clone)]
pub struct Keys {
    /// What the sign-in link carries and scripts send as a Bearer token.
    pub login: String,
    cookie: String,
    pub bridge: String,
}

fn derive(secret: &[u8], what: &str) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("any key length works");
    m.update(what.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

impl Keys {
    /// The data folder's secret (made the first time, readable by you only).
    pub fn load(data: &Path) -> anyhow::Result<Keys> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let p = data.join("secret");
        let secret = match std::fs::read(&p) {
            Ok(b) if b.len() >= 32 => b,
            _ => {
                let mut b = vec![0u8; 32];
                rand::RngCore::fill_bytes(&mut rand::rng(), &mut b);
                let hexed = hex::encode(&b).into_bytes();
                let tmp = data.join(format!("secret.tmp-{}", std::process::id()));
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&tmp)?;
                f.write_all(&hexed)?;
                std::fs::rename(&tmp, &p)?;
                hexed
            }
        };
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
        Ok(Keys {
            login: derive(&secret, "login"),
            cookie: derive(&secret, "cookie"),
            bridge: derive(&secret, "bridge"),
        })
    }

    #[cfg(test)]
    pub fn for_tests(seed: &str) -> Keys {
        let s = seed.as_bytes();
        Keys {
            login: derive(s, "login"),
            cookie: derive(s, "cookie"),
            bridge: derive(s, "bridge"),
        }
    }

    pub fn check_login(&self, key: &str) -> bool {
        eq(key, &self.login)
    }

    pub fn check_bridge(&self, token: &str) -> bool {
        eq(token, &self.bridge)
    }

    /// Whether the request is signed in (cookie or Bearer).
    pub fn signed_in(&self, h: &HeaderMap) -> bool {
        if let Some(a) = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
            if let Some(t) = a.strip_prefix("Bearer ") {
                return self.check_login(t.trim());
            }
        }
        h.get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|c| c.split(';'))
            .filter_map(|kv| kv.trim().split_once('='))
            .any(|(k, v)| k == COOKIE && eq(v, &self.cookie))
    }

    pub fn set_cookie(&self) -> HeaderValue {
        HeaderValue::from_str(&format!(
            "{COOKIE}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000",
            self.cookie
        ))
        .expect("hex is a valid header")
    }
}

fn eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// The Host header names this computer (blocks DNS rebinding).
pub fn host_ok(h: &HeaderMap) -> bool {
    let Some(host) = h.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let name = if host.starts_with('[') {
        host.split(']')
            .next()
            .map(|s| format!("{s}]"))
            .unwrap_or_default()
    } else {
        host.rsplit_once(':')
            .map(|(n, _)| n.to_string())
            .unwrap_or_else(|| host.to_string())
    };
    ALLOWED_HOSTS.contains(&name.as_str())
}

/// An Origin, when there is one, is this app's (`http://127.0.0.1:...` and the like).
pub fn origin_ok(h: &HeaderMap) -> bool {
    match h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(o) => ALLOWED_HOSTS
            .iter()
            .any(|a| o == format!("http://{a}") || o.starts_with(&format!("http://{a}:"))),
    }
}

/// A browser's Sec-Fetch-Site, when it sends one, says the request comes from this app (or the
/// address bar), not from another site or another port on this computer.
pub fn fetch_site_ok(h: &HeaderMap) -> bool {
    match h.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        None => true,
        Some(s) => s == "same-origin" || s == "none",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn signing_in() {
        let k = Keys::for_tests("s");
        assert!(!k.signed_in(&headers(&[])));
        assert!(k.signed_in(&headers(&[(
            "authorization",
            &format!("Bearer {}", k.login)
        )])));
        assert!(!k.signed_in(&headers(&[("authorization", "Bearer nope")])));
        let c = k
            .set_cookie()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        assert!(k.signed_in(&headers(&[("cookie", &format!("other=1; {c}"))])));
        assert!(!k.signed_in(&headers(&[("cookie", "jardin=forged")])));
        assert!(
            k.check_bridge(&k.bridge) && !k.check_bridge(&k.login),
            "the bridge token isn't the login key"
        );
    }

    #[test]
    fn where_requests_come_from() {
        assert!(host_ok(&headers(&[("host", "127.0.0.1:8787")])));
        assert!(host_ok(&headers(&[("host", "[::1]:8787")])));
        assert!(!host_ok(&headers(&[("host", "evil.example:8787")])));
        assert!(!host_ok(&headers(&[])));
        assert!(origin_ok(&headers(&[("origin", "http://localhost:8787")])));
        assert!(!origin_ok(&headers(&[(
            "origin",
            "http://localhost.evil.example"
        )])));
        assert!(!origin_ok(&headers(&[("origin", "null")])));
        assert!(fetch_site_ok(&headers(&[(
            "sec-fetch-site",
            "same-origin"
        )])));
        assert!(
            !fetch_site_ok(&headers(&[("sec-fetch-site", "same-site")])),
            "another port on this computer is same-site"
        );
        assert!(!fetch_site_ok(&headers(&[(
            "sec-fetch-site",
            "cross-site"
        )])));
    }
}
