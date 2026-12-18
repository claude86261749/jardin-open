//! Google accounts and addresses: which account a tab is on, which one chats run as.
//!
//! Google puts the account in the address: `/u/3/` (or `?authuser=3`) is the fourth account
//! signed in to Firefox, and no `/u/` is the first, `/u/0`. Settings › Accounts names them
//! ([`chat_accounts`]) and picks the one chats run on ([`active_account`]); without one, the
//! site's address in Settings › Runner decides.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::settings::RunnerSettings;
use crate::util::py;

/// A Google account for chats: its number in Google's addresses, and your name for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    pub n: i64,
    pub label: String,
}

impl Account {
    /// The address part for this account: `/u/3`.
    pub fn part(&self) -> String {
        format!("/u/{}", self.n)
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({"n": self.n, "label": self.label})
    }
}

static U_PART: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^https?://[^/]+(/u/\d+)(?:[/?#]|$)").unwrap());
static AUTHUSER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^https?://[^?#]*\?(?:[^#]*&)?authuser=(\d+)(?:[&#]|$)").unwrap());
static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://([^/]+)").unwrap());
static ORIGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://[^/]+").unwrap());
static ORIGIN_ACCOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(https?://[^/]+(?:/u/\d+)?)(?:/|$)").unwrap());

/// The account part of an address (`/u/3`, also from `?authuser=3`), or None when it names none.
pub fn account_of(url: Option<&str>) -> Option<String> {
    let url = url.unwrap_or("");
    if let Some(c) = U_PART.captures(url) {
        return Some(c[1].to_string());
    }
    AUTHUSER.captures(url).map(|c| format!("/u/{}", &c[1]))
}

/// Whether two account parts name the same account: no `/u/` is the first one, `/u/0`.
pub fn same_account(a: Option<&str>, b: Option<&str>) -> bool {
    a.unwrap_or("/u/0") == b.unwrap_or("/u/0")
}

/// The host of an address (or the text itself when it isn't one).
pub fn host_of(url: Option<&str>) -> String {
    let url = url.unwrap_or("");
    HOST.captures(url)
        .map(|c| c[1].to_string())
        .unwrap_or_else(|| url.to_string())
}

/// `scheme://host` of an address.
pub fn origin_of(url: &str) -> Option<String> {
    ORIGIN.find(url).map(|m| m.as_str().to_string())
}

/// AI Studio's new-chat page on the same host and account as `url`, else `fallback`.
pub fn new_chat_url(url: Option<&str>, fallback: &str) -> String {
    match ORIGIN_ACCOUNT.captures(url.unwrap_or("")) {
        Some(c) => format!("{}/prompts/new_chat", &c[1]),
        None => fallback.to_string(),
    }
}

/// The accounts in Settings › Accounts, cleaned: numbers 0 to 99, each once, with a label.
pub fn chat_accounts(cfg: &RunnerSettings) -> Vec<Account> {
    let mut out: Vec<Account> = Vec::new();
    for a in &cfg.chat_accounts {
        let Some(o) = a.as_object() else { continue };
        let Some(n) = o.get("n").and_then(py::py_int) else {
            continue;
        };
        if !(0..100).contains(&n) || out.iter().any(|x| x.n == n) {
            continue;
        }
        let label = match o.get("label") {
            Some(v) if jardin_core::json::truthy(Some(v)) => py::py_str(v),
            _ => String::new(),
        };
        let label = py::take_chars(label.trim(), 80);
        let label = if label.is_empty() {
            format!("Account {n}")
        } else {
            label
        };
        out.push(Account { n, label });
    }
    out
}

/// The account chats run on now, when one is chosen.
pub fn active_account(cfg: &RunnerSettings) -> Option<Account> {
    let n = cfg.chat_account;
    if n < 0 {
        return None;
    }
    Some(
        chat_accounts(cfg)
            .into_iter()
            .find(|a| a.n == n)
            .unwrap_or(Account {
                n,
                label: format!("Account {n}"),
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn addresses() {
        assert_eq!(
            account_of(Some("https://aistudio.google.com/u/3/prompts/x")).as_deref(),
            Some("/u/3")
        );
        assert_eq!(
            account_of(Some("https://gemini.google.com/app?authuser=2")).as_deref(),
            Some("/u/2")
        );
        assert_eq!(account_of(Some("https://gemini.google.com/app")), None);
        assert!(same_account(None, Some("/u/0")));
        assert!(!same_account(Some("/u/1"), None));
        assert_eq!(
            host_of(Some("http://localhost:9100/prompts/new_chat")),
            "localhost:9100"
        );
        assert_eq!(
            new_chat_url(Some("http://localhost:9100/u/2/prompts/abc"), "x"),
            "http://localhost:9100/u/2/prompts/new_chat"
        );
        assert_eq!(new_chat_url(None, "fallback"), "fallback");
    }

    #[test]
    fn accounts_are_cleaned() {
        let cfg = RunnerSettings {
            chat_accounts: vec![
                json!({"n": 1, "label": "Work"}),
                json!({"n": 1}),
                json!({"n": 200}),
                json!("x"),
                json!({"n": "2"}),
            ],
            chat_account: 2,
            ..Default::default()
        };
        let a = chat_accounts(&cfg);
        assert_eq!(
            a,
            vec![
                Account {
                    n: 1,
                    label: "Work".into()
                },
                Account {
                    n: 2,
                    label: "Account 2".into()
                }
            ]
        );
        assert_eq!(active_account(&cfg).unwrap().n, 2);
        assert_eq!(active_account(&RunnerSettings::default()), None);
    }
}
