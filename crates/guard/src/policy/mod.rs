//! What a code session's guard lets through: a pure decision, testable without a network.
//!
//! Every request from a session's sandbox goes through the guard ([`crate::proxy`]); the sandbox
//! has no network of its own. The guard never makes a request of its own and never changes one:
//! it forwards a request unchanged, or answers it itself (503).
//!
//! The rules come from a policy file per agy build (`crates/guard/policies/`, see [`Policy`]),
//! checked against that build's own traffic. For Google's addresses:
//! - Always blocked (telemetry, analytics, remote control): never leave.
//! - Content (anything that carries what you or the agent write) leaves only once agy's own
//!   fetchUserInfo has come back, in this session, with telemetry off; while it hasn't, it's held
//!   (503, agy tries again). An answer with telemetry on, or one that can't be read, stops the
//!   session (a violation).
//! - The sign-in terminal (`signin`) is where telemetry gets switched off: a new account has it
//!   on, so there an answer with telemetry on (or one that can't be read) doesn't stop agy.
//!   Everything else is as in a session: content stays held until telemetry is off, uploads
//!   never leave, and switching telemetry on is refused, so switching it off in /config is all
//!   that can happen.
//! - setUserSettings that would switch telemetry on is refused.
//! - Forwarded: what agy needs to sign in and start; other Google endpoints are refused until
//!   added to a policy file on purpose.
//!
//! Other hosts are the agent's own tools (curl, pip, git over https, ...): forwarded and logged
//! (the proxy still keeps them off this computer and the local network).

mod json;
mod rules;

use serde::{Deserialize, Serialize};

pub use rules::{
    Build, Policy, agy_verified, all as policies, for_sha256, for_version, verified_version,
};

use rules::HostClass;

/// What the guard does with a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Sent on unchanged.
    Forward,
    /// Answered 503 for now: content, until agy's own check says telemetry is off.
    Hold,
    /// Answered 503: never sent.
    Block,
    /// Answered 503 with the reason. No rule decides it today; kept so the log format has it.
    Stop,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Forward => "forward",
            Verdict::Hold => "hold",
            Verdict::Block => "block",
            Verdict::Stop => "stop",
        }
    }
}

/// What kind of request it is, as the session's shield groups them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Telemetry,
    Content,
    Setup,
    Settings,
    Tool,
    Colab,
    Drive,
    /// This computer or the local network (the proxy refuses them).
    Local,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Telemetry => "telemetry",
            Kind::Content => "content",
            Kind::Setup => "setup",
            Kind::Settings => "settings",
            Kind::Tool => "tool",
            Kind::Colab => "colab",
            Kind::Drive => "drive",
            Kind::Local => "local",
            Kind::Other => "other",
        }
    }
}

/// A decision and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub verdict: Verdict,
    pub reason: String,
    pub kind: Kind,
}

impl Decision {
    pub fn forward(reason: impl Into<String>, kind: Kind) -> Self {
        Self {
            verdict: Verdict::Forward,
            reason: reason.into(),
            kind,
        }
    }
    pub fn hold(reason: impl Into<String>, kind: Kind) -> Self {
        Self {
            verdict: Verdict::Hold,
            reason: reason.into(),
            kind,
        }
    }
    pub fn block(reason: impl Into<String>, kind: Kind) -> Self {
        Self {
            verdict: Verdict::Block,
            reason: reason.into(),
            kind,
        }
    }
    pub fn is_forward(&self) -> bool {
        self.verdict == Verdict::Forward
    }
}

/// A request's body, as far as the decision needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body<'a> {
    /// No body.
    None,
    /// The body, read in full and decoded.
    Read(&'a [u8]),
    /// There is a body the guard didn't read: not needed, over the cap, or in an encoding it
    /// can't read.
    Unread,
}

impl Body<'_> {
    fn is_empty(&self) -> bool {
        match self {
            Body::None => true,
            Body::Read(b) => b.is_empty(),
            Body::Unread => false,
        }
    }
}

/// How many requests got each verdict, in the order the verdicts first came up (as the old
/// guard's `counts` dict).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts(Vec<(Verdict, u64)>);

impl Counts {
    pub fn get(&self, v: Verdict) -> u64 {
        self.0.iter().find(|(k, _)| *k == v).map_or(0, |(_, n)| *n)
    }
    pub fn iter(&self) -> impl Iterator<Item = (Verdict, u64)> + '_ {
        self.0.iter().copied()
    }
    fn add(&mut self, v: Verdict) {
        match self.0.iter_mut().find(|(k, _)| *k == v) {
            Some((_, n)) => *n += 1,
            None => self.0.push((v, 1)),
        }
    }
}

impl Serialize for Counts {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, n) in &self.0 {
            m.serialize_entry(k.as_str(), n)?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for Counts {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let m = serde_json::Map::deserialize(d)?;
        let mut out = Vec::new();
        for (k, n) in m {
            let v: Verdict = serde_json::from_value(serde_json::Value::String(k))
                .map_err(serde::de::Error::custom)?;
            out.push((
                v,
                n.as_u64()
                    .ok_or_else(|| serde::de::Error::custom("a count"))?,
            ));
        }
        Ok(Counts(out))
    }
}

/// What the guard knows, as guard-state.json has it (without `at` and `pid`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// agy's own fetchUserInfo said telemetry is off: content goes through.
    pub telemetry_ok: bool,
    /// ... said it's on (in the sign-in terminal: still to be switched off).
    pub telemetry_on: bool,
    /// When agy's check last answered (seconds since the epoch).
    pub checked_at: Option<f64>,
    /// Why the session was stopped; everything is refused from then on.
    pub violation: Option<String>,
    pub counts: Counts,
    pub colab: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drive: bool,
    pub signin: bool,
}

/// One session's guard: its settings, what agy's check said, and the decisions so far.
#[derive(Debug, Clone)]
pub struct GuardState {
    policy: &'static Policy,
    colab: bool,
    drive: bool,
    signin: bool,
    telemetry_ok: bool,
    telemetry_on: bool,
    telemetry_checked_at: Option<f64>,
    violation: Option<String>,
    counts: Counts,
}

impl Default for GuardState {
    fn default() -> Self {
        Self::new(false, false)
    }
}

/// A host as the policy matches it: lowercase, without trailing dots.
pub fn normalize_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// cloudcode-pa's method in a path, by the newest policy:
/// `/v1internal:streamGenerateContent?alt=sse` -> `streamGenerateContent`,
/// `/v1internal/cascadeNuxes` -> `cascadeNuxes`.
pub fn method_of(path: &str) -> Option<&str> {
    Policy::latest().method_of(path)
}

impl GuardState {
    /// A session's guard by the newest policy. `colab`: the session may reach Colab. `signin`:
    /// the sign-in terminal, where telemetry on is switched off rather than a stop.
    pub fn new(colab: bool, signin: bool) -> Self {
        Self::with_policy(Policy::latest(), colab, signin)
    }

    /// As [`GuardState::new`], by the policy for a given agy build.
    pub fn with_policy(policy: &'static Policy, colab: bool, signin: bool) -> Self {
        Self {
            policy,
            colab,
            drive: false,
            signin,
            telemetry_ok: false,
            telemetry_on: false,
            telemetry_checked_at: None,
            violation: None,
            counts: Counts::default(),
        }
    }

    /// Enables or disables Google Drive API access for this guard.
    pub fn with_drive(mut self, drive: bool) -> Self {
        self.drive = drive;
        self
    }

    pub fn policy(&self) -> &'static Policy {
        self.policy
    }
    pub fn colab(&self) -> bool {
        self.colab
    }
    pub fn drive(&self) -> bool {
        self.drive
    }
    pub fn signin(&self) -> bool {
        self.signin
    }
    pub fn telemetry_ok(&self) -> bool {
        self.telemetry_ok
    }
    pub fn telemetry_on(&self) -> bool {
        self.telemetry_on
    }
    pub fn checked_at(&self) -> Option<f64> {
        self.telemetry_checked_at
    }
    pub fn violation(&self) -> Option<&str> {
        self.violation.as_deref()
    }
    pub fn counts(&self) -> &Counts {
        &self.counts
    }

    // ------------------------------------------------------------ requests

    /// Decides a request and counts the decision. `body` is the request's body, if it has one
    /// (as the old guard was given it).
    pub fn decide(
        &mut self,
        method: &str,
        host: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Decision {
        let d = self.evaluate(method, host, path, body.map_or(Body::None, Body::Read));
        self.count(&d);
        d
    }

    /// Counts a decision (made by [`GuardState::evaluate`], or by the proxy itself).
    pub fn count(&mut self, d: &Decision) {
        self.counts.add(d.verdict);
    }

    /// Whether deciding this request needs its body (only setUserSettings does).
    pub fn needs_body(&self, host: &str, path: &str) -> bool {
        let host = normalize_host(host);
        self.violation.is_none()
            && self.policy.is_cloudcode(&host)
            && self.policy.method_of(path) == Some(self.policy.telemetry.settings_method.as_str())
    }

    /// Whether this request's answer is agy's own telemetry check, which
    /// [`GuardState::saw_response`] reads.
    pub fn watches_response(&self, host: &str, path: &str) -> bool {
        let host = normalize_host(host);
        self.policy.is_cloudcode(&host)
            && self.policy.method_of(path) == Some(self.policy.telemetry.check_method.as_str())
    }

    /// The decision, without counting it.
    pub fn evaluate(&self, method: &str, host: &str, path: &str, body: Body<'_>) -> Decision {
        let host = normalize_host(host);
        let path = if path.is_empty() { "/" } else { path };
        let p = self.policy;
        if let Some(v) = &self.violation {
            return Decision::block(format!("session stopped: {v}"), Kind::Telemetry);
        }
        match p.host_class(&host) {
            HostClass::AlwaysBlocked => {
                return Decision::block("telemetry upload", Kind::Telemetry);
            }
            HostClass::Colab => {
                return if self.colab {
                    Decision::forward("Colab", Kind::Colab)
                } else {
                    Decision::block("Colab access is off", Kind::Colab)
                };
            }
            HostClass::Cloudcode => return self.cloudcode(path, body),
            HostClass::Other => {}
        }
        let path_only = path.split('?').next().unwrap_or("");
        if p.sign_in(&host, path_only) {
            return Decision::forward("sign-in", Kind::Setup);
        }
        if method == "GET" && body.is_empty() {
            if let Some(what) = p.get_only(&host, path_only) {
                return Decision::forward(format!("{what} (GET)"), Kind::Setup);
            }
        }
        if self.drive && p.is_drive(&host, path_only) {
            return Decision::forward("Google Drive", Kind::Drive);
        }
        if p.is_google(&host) {
            return Decision::block("a Google address not on the guard's list", Kind::Other);
        }
        Decision::forward("the agent's own tool traffic", Kind::Tool)
    }

    fn cloudcode(&self, path: &str, body: Body<'_>) -> Decision {
        let p = self.policy;
        let Some(m) = p.method_of(path) else {
            return Decision::block(format!("{path}: not on the guard's list"), Kind::Other);
        };
        if p.always_blocked(m) {
            return Decision::block(format!("{m}: reporting"), Kind::Telemetry);
        }
        if p.content(m) {
            return if self.telemetry_ok {
                Decision::forward(format!("{m}: telemetry is off"), Kind::Content)
            } else {
                Decision::hold(
                    format!("{m}: waiting for agy's own check that telemetry is off"),
                    Kind::Content,
                )
            };
        }
        if m == p.telemetry.settings_method {
            return self.settings(m, body);
        }
        if p.forwarded(m) {
            return Decision::forward(format!("{m}: setup"), Kind::Setup);
        }
        Decision::block(format!("{m}: not on the guard's list"), Kind::Other)
    }

    /// setUserSettings: forwarded only when it doesn't switch telemetry on, as far as Google
    /// could read it (any spelling of the field, anywhere in the body).
    fn settings(&self, m: &str, body: Body<'_>) -> Decision {
        let t = &self.policy.telemetry;
        let unreadable = |why: Option<String>| {
            let why = why.map(|w| format!(" ({w})")).unwrap_or_default();
            Decision::block(format!("{m}: can't read it{why}"), Kind::Settings)
        };
        let bytes: &[u8] = match body {
            Body::None => b"{}",
            Body::Read([]) => b"{}",
            Body::Read(b) => b,
            Body::Unread => {
                return unreadable(Some(
                    "its body wasn't read: too large, or an encoding the guard can't read".into(),
                ));
            }
        };
        let v = match json::parse_strict(bytes) {
            Ok(v) => v,
            Err(e) if e.contains("twice") => return unreadable(Some(e)),
            Err(_) => return unreadable(None),
        };
        let Some(top) = v.as_object() else {
            return unreadable(None);
        };
        if !top.get(&t.settings_field).is_some_and(|s| s.is_object()) {
            return unreadable(None);
        }
        let others = json::other_spellings(top, &t.settings_field);
        if !others.is_empty() {
            return unreadable(Some(format!(
                "{} is also given as {}",
                t.settings_field,
                others.join(", ")
            )));
        }
        if json::any_truthy(&v, &json::loose(&t.enabled_field)) {
            return Decision::block(format!("{m}: would switch telemetry on"), Kind::Settings);
        }
        Decision::forward(format!("{m}: telemetry stays off"), Kind::Settings)
    }

    // ------------------------------------------------------------ answers agy got

    /// Reads agy's own fetchUserInfo answers: opens the gate when telemetry is off, stops the
    /// session when it's on or the answer can't be read (in the sign-in terminal, the gate just
    /// stays shut). `body` is `None` when the proxy couldn't read it (too large, or encoded in a
    /// way it can't read). Returns a violation, if any. Once there is one, nothing changes.
    pub fn saw_response(
        &mut self,
        host: &str,
        path: &str,
        status: u16,
        body: Option<&[u8]>,
        now: f64,
    ) -> Option<String> {
        if self.violation.is_some() || !self.watches_response(host, path) {
            return None;
        }
        if status != 200 {
            return None; // not an answer about the setting: the gate stays as it is
        }
        let on = match self.read_setting(body) {
            Ok(on) => on,
            Err(e) => {
                self.telemetry_ok = false;
                if self.signin {
                    return None; // content stays held
                }
                self.violation = Some(format!("couldn't read agy's telemetry setting ({e})"));
                return self.violation.clone();
            }
        };
        self.telemetry_checked_at = Some(now);
        if on {
            self.telemetry_ok = false;
            self.telemetry_on = true;
            if self.signin {
                return None; // to be switched off in /config, here; content stays held until then
            }
            self.violation =
                Some("telemetry is on for this account (Enable Telemetry in /config)".into());
            return self.violation.clone();
        }
        self.telemetry_ok = true;
        self.telemetry_on = false;
        None
    }

    /// Whether a fetchUserInfo answer says telemetry is on; an error when it can't be read.
    fn read_setting(&self, body: Option<&[u8]>) -> Result<bool, String> {
        let t = &self.policy.telemetry;
        let body =
            body.ok_or("its answer wasn't read: too large, or an encoding the guard can't read")?;
        let v = json::parse_strict(body)?;
        let top = v.as_object().ok_or(format!("no {}", t.settings_field))?;
        let settings = top
            .get(&t.settings_field)
            .filter(|s| s.is_object())
            .ok_or(format!("no {}", t.settings_field))?;
        let enabled = json::loose(&t.enabled_field);
        // Any spelling counts: fail closed if Google ever answers in another one.
        let on = json::any_truthy(settings, &enabled)
            || json::other_spellings(top, &t.settings_field)
                .iter()
                .any(|k| json::any_truthy(&top[*k], &enabled));
        Ok(on)
    }

    pub fn summary(&self) -> Summary {
        Summary {
            telemetry_ok: self.telemetry_ok,
            telemetry_on: self.telemetry_on,
            checked_at: self.telemetry_checked_at,
            violation: self.violation.clone(),
            counts: self.counts.clone(),
            colab: self.colab,
            drive: self.drive,
            signin: self.signin,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CC: &str = "daily-cloudcode-pa.googleapis.com";

    #[test]
    fn counts_keep_first_seen_order() {
        let mut g = GuardState::default();
        g.decide("POST", "play.googleapis.com", "/log", Some(b"x"));
        g.decide("GET", "pypi.org", "/simple/", None);
        g.decide("POST", "play.googleapis.com", "/log", Some(b"x"));
        let s = serde_json::to_string(&g.summary().counts).unwrap();
        assert_eq!(s, r#"{"block":2,"forward":1}"#);
        let back: Counts = serde_json::from_str(&s).unwrap();
        assert_eq!(back, g.summary().counts);
    }

    #[test]
    fn hosts_are_normalized() {
        let mut g = GuardState::default();
        assert_eq!(
            g.decide("POST", "PLAY.googleapis.com.", "/log", Some(b"x"))
                .verdict,
            Verdict::Block
        );
        g.saw_response(
            "Daily-Cloudcode-PA.googleapis.com.",
            "/v1internal:fetchUserInfo",
            200,
            Some(b"{\"userSettings\":{}}"),
            1.0,
        );
        assert!(g.telemetry_ok());
    }

    #[test]
    fn cloudcode_paths_must_be_a_plain_method() {
        let g = GuardState::default();
        for p in [
            "/v1internal:loadCodeAssist/../streamGenerateContent",
            "/v1internal:loadCodeAssist/x",
            "/v1internal:load%43odeAssist",
            "//v1internal:loadCodeAssist",
            "/v1internal:loadCodeAssist;x",
        ] {
            let d = g.evaluate("POST", CC, p, Body::None);
            assert_eq!(d.verdict, Verdict::Block, "{p}: {d:?}");
        }
        assert_eq!(
            g.evaluate("POST", CC, "/v1internal:loadCodeAssist?x=1", Body::None)
                .verdict,
            Verdict::Forward
        );
    }

    #[test]
    fn settings_read_as_google_would() {
        let g = GuardState::default();
        let m = "/v1internal:setUserSettings";
        let v = |b: &[u8]| g.evaluate("POST", CC, m, Body::Read(b));
        assert_eq!(v(br#"{"userSettings":{}}"#).verdict, Verdict::Forward);
        assert_eq!(
            v(br#"{"userSettings":{"telemetryEnabled":false}}"#).verdict,
            Verdict::Forward
        );
        assert_eq!(
            v(br#"{"userSettings":{"telemetryEnabled":false,"other":1}}"#).verdict,
            Verdict::Forward
        );
        for bad in [
            &br#"{"userSettings":{"telemetryEnabled":false,"telemetryEnabled":true}}"#[..],
            br#"{"userSettings":{"telemetry_enabled":true}}"#,
            br#"{"userSettings":{"TelemetryEnabled":"yes"}}"#,
            br#"{"userSettings":{},"user_settings":{"telemetryEnabled":true}}"#,
            br#"{"userSettings":{},"telemetryEnabled":true}"#,
            b"[]",
            b"null",
        ] {
            assert_eq!(
                v(bad).verdict,
                Verdict::Block,
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(
            g.evaluate("POST", CC, m, Body::Unread).verdict,
            Verdict::Block
        );
        assert_eq!(
            g.evaluate("POST", CC, m, Body::None).verdict,
            Verdict::Block
        );
        assert!(g.needs_body(CC, m));
        assert!(!g.needs_body(CC, "/v1internal:loadCodeAssist"));
        assert!(!g.needs_body("pypi.org", m));
    }

    #[test]
    fn a_get_with_a_body_is_not_a_plain_fetch() {
        let g = GuardState::default();
        let d = g.evaluate(
            "GET",
            "aicode.googleapis.com",
            "/v1alpha:fetchConfig",
            Body::Unread,
        );
        assert_eq!(d.verdict, Verdict::Block);
        let d = g.evaluate(
            "GET",
            "www.gstatic.com",
            "/antigravity/../x.json",
            Body::None,
        );
        assert_eq!(d.verdict, Verdict::Block);
    }

    #[test]
    fn answers_in_other_spellings_or_unread_fail_closed() {
        let mut g = GuardState::default();
        let v = g.saw_response(
            CC,
            "/v1internal:fetchUserInfo",
            200,
            Some(br#"{"userSettings":{"telemetry_enabled":true}}"#),
            1.0,
        );
        assert!(v.unwrap().contains("telemetry is on"));
        let mut g = GuardState::default();
        let v = g.saw_response(CC, "/v1internal:fetchUserInfo", 200, None, 1.0);
        assert!(v.unwrap().contains("couldn't read"));
        // once stopped, a later answer changes nothing
        g.saw_response(
            CC,
            "/v1internal:fetchUserInfo",
            200,
            Some(br#"{"userSettings":{}}"#),
            2.0,
        );
        assert!(!g.telemetry_ok());
    }
}
