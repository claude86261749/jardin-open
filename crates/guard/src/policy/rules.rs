//! The policy files: what the guard knows about one agy build, read from
//! `crates/guard/policies/agy-<version>.toml` (embedded when the guard is built).
//!
//! Every file is checked when it's read, so a mistake in one is an error at start, never a rule
//! that quietly lets something through: patterns must be anchored at both ends, the method lists
//! must not overlap, the settings method is decided on its own, and unknown keys are refused (a
//! misspelt key would otherwise be a rule that's silently missing).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use anyhow::{Context, bail, ensure};
use regex::{Regex, RegexSet};
use serde::Deserialize;

/// The policy files built into the guard: (file name, contents).
const EMBEDDED: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/policies.rs"));

static POLICIES: LazyLock<Result<Vec<Policy>, String>> = LazyLock::new(|| {
    let mut out = Vec::new();
    for (name, text) in EMBEDDED {
        out.push(
            Policy::parse(text)
                .with_context(|| format!("policies/{name}"))
                .map_err(|e| format!("{e:#}"))?,
        );
    }
    check_set(&out).map_err(|e| format!("{e:#}"))?;
    out.sort_by_key(|a| version_key(&a.agy));
    Ok(out)
});

/// Every embedded policy, oldest agy first; an error if any file can't be read.
pub fn all() -> anyhow::Result<&'static [Policy]> {
    match &*POLICIES {
        Ok(p) => Ok(p),
        Err(e) => bail!("the guard's policy files: {e}"),
    }
}

/// The agy build whose binary has this sha256 (hex), if a policy was checked against it. The
/// server runs no other agy.
pub fn verified_version(sha256_hex: &str) -> Option<&'static str> {
    for_sha256(sha256_hex).map(|p| p.agy.as_str())
}

/// The policy checked against the agy binary with this sha256 (hex).
pub fn for_sha256(sha256_hex: &str) -> Option<&'static Policy> {
    let want = sha256_hex.trim().to_ascii_lowercase();
    all()
        .ok()?
        .iter()
        .find(|p| p.builds.iter().any(|b| b.sha256 == want))
}

/// The policy for an agy version ("1.5.21").
pub fn for_version(version: &str) -> Option<&'static Policy> {
    all().ok()?.iter().find(|p| p.agy == version)
}

/// Every verified agy build: (sha256, version), as the old `AGY_VERIFIED` table.
pub fn agy_verified() -> Vec<(&'static str, &'static str)> {
    all()
        .map(|ps| {
            ps.iter()
                .flat_map(|p| {
                    p.builds
                        .iter()
                        .map(move |b| (b.sha256.as_str(), p.agy.as_str()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One policy file, read and checked.
#[derive(Debug)]
pub struct Policy {
    /// The agy version it was checked against.
    pub agy: String,
    /// When it was checked (as the file says, e.g. "2026-12").
    pub checked: String,
    /// The agy binaries it was checked against.
    pub builds: Vec<Build>,
    pub(crate) telemetry: Telemetry,
    google_domains: Vec<String>,
    cloudcode: RegexSet,
    always_blocked_hosts: RegexSet,
    colab: RegexSet,
    method: Regex,
    always_blocked: BTreeSet<String>,
    content: BTreeSet<String>,
    forwarded: BTreeSet<String>,
    sign_in_paths: Vec<(String, String)>,
    sign_in_hosts: RegexSet,
    get_only: Vec<GetOnly>,
    drive: Vec<DrivePath>,
}

/// An agy binary a policy was checked against.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub sha256: String,
    pub source: String,
}

/// Where agy keeps its telemetry setting.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Telemetry {
    pub check_method: String,
    pub settings_method: String,
    pub settings_field: String,
    pub enabled_field: String,
}

#[derive(Debug)]
struct GetOnly {
    what: String,
    host: Regex,
    path: Regex,
}

#[derive(Debug)]
struct DrivePath {
    host: Regex,
    path: Regex,
}

/// What a host is to the policy, in the order the decision asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostClass {
    AlwaysBlocked,
    Colab,
    Cloudcode,
    Other,
}

impl Policy {
    /// The newest embedded policy.
    pub fn latest() -> &'static Policy {
        // The embedded files are checked by the tests, so a build that can't read them doesn't
        // ship; this is the one place that would stop on one anyway.
        all()
            .expect("the guard's embedded policy files")
            .last()
            .expect("at least one policy file")
    }

    /// cloudcode-pa's method in a path (`/v1internal:streamGenerateContent?alt=sse` ->
    /// `streamGenerateContent`), if the path is a plain method call.
    pub fn method_of<'p>(&self, path: &'p str) -> Option<&'p str> {
        let path = path.split('?').next().unwrap_or("");
        self.method
            .captures(path)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
    }

    pub(crate) fn host_class(&self, host: &str) -> HostClass {
        if self.always_blocked_hosts.is_match(host) {
            HostClass::AlwaysBlocked
        } else if self.colab.is_match(host) {
            HostClass::Colab
        } else if self.cloudcode.is_match(host) {
            HostClass::Cloudcode
        } else {
            HostClass::Other
        }
    }

    pub(crate) fn is_cloudcode(&self, host: &str) -> bool {
        self.cloudcode.is_match(host)
    }

    pub(crate) fn always_blocked(&self, method: &str) -> bool {
        self.always_blocked.contains(method)
    }

    pub(crate) fn content(&self, method: &str) -> bool {
        self.content.contains(method)
    }

    pub(crate) fn forwarded(&self, method: &str) -> bool {
        self.forwarded.contains(method)
    }

    pub(crate) fn sign_in(&self, host: &str, path_only: &str) -> bool {
        self.sign_in_paths
            .iter()
            .any(|(h, p)| h == host && p == path_only)
            || self.sign_in_hosts.is_match(host)
    }

    /// The GET-only fetch this is, if any (its description).
    pub(crate) fn get_only(&self, host: &str, path_only: &str) -> Option<&str> {
        self.get_only
            .iter()
            .find(|g| g.host.is_match(host) && g.path.is_match(path_only))
            .map(|g| g.what.as_str())
    }

    /// Whether this host and path belong to Google Drive's API (allowed only when Drive is on).
    pub(crate) fn is_drive(&self, host: &str, path_only: &str) -> bool {
        self.drive
            .iter()
            .any(|d| d.host.is_match(host) && d.path.is_match(path_only))
    }

    pub(crate) fn is_google(&self, host: &str) -> bool {
        self.google_domains.iter().any(|d| {
            host == d
                || host
                    .strip_suffix(d.as_str())
                    .is_some_and(|rest| rest.ends_with('.'))
        })
    }

    /// Reads and checks one policy file.
    pub fn parse(text: &str) -> anyhow::Result<Policy> {
        let f: File = toml::from_str(text).context("not a policy file")?;
        ensure!(
            f.schema == 1,
            "schema {} (this guard reads schema 1)",
            f.schema
        );
        ensure!(
            !f.agy.version.is_empty() && version_key(&f.agy.version).is_some(),
            "agy.version: a version like 1.5.21"
        );
        ensure!(
            !f.agy.builds.is_empty(),
            "agy.builds: at least one agy binary"
        );
        for b in &f.agy.builds {
            ensure!(
                b.sha256.len() == 64
                    && b.sha256
                        .bytes()
                        .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
                "agy.builds: sha256 is 64 lowercase hex characters ({:?})",
                b.sha256
            );
        }
        let t = &f.telemetry;
        for (k, v) in [
            ("check_method", &t.check_method),
            ("settings_method", &t.settings_method),
            ("settings_field", &t.settings_field),
            ("enabled_field", &t.enabled_field),
        ] {
            ensure!(!v.is_empty(), "telemetry.{k} is empty");
        }
        for d in &f.hosts.google_domains {
            ensure!(
                !d.is_empty()
                    && !d.starts_with('.')
                    && !d.ends_with('.')
                    && d.bytes()
                        .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-')),
                "hosts.google_domains: {d:?} isn't a lowercase domain"
            );
        }
        let method = anchored("cloudcode.method", &f.cloudcode.method)?;
        ensure!(
            method.captures_len() == 2,
            "cloudcode.method: exactly one group, the method"
        );
        let c = &f.cloudcode;
        for (a, an, b, bn) in [
            (&c.always_blocked, "always_blocked", &c.content, "content"),
            (
                &c.always_blocked,
                "always_blocked",
                &c.forwarded,
                "forwarded",
            ),
            (&c.content, "content", &c.forwarded, "forwarded"),
        ] {
            let both: Vec<_> = a.intersection(b).collect();
            ensure!(
                both.is_empty(),
                "cloudcode.{an} and cloudcode.{bn} both list {both:?}"
            );
        }
        let all_methods = || {
            c.always_blocked
                .iter()
                .chain(&c.content)
                .chain(&c.forwarded)
        };
        ensure!(
            !all_methods().any(|m| *m == t.settings_method),
            "telemetry.settings_method ({}) is decided on its own: list it in no cloudcode list",
            t.settings_method
        );
        ensure!(
            c.forwarded.contains(&t.check_method),
            "telemetry.check_method ({}) must be in cloudcode.forwarded: its answer opens the gate",
            t.check_method
        );
        for m in all_methods().chain([&t.check_method, &t.settings_method]) {
            ensure!(
                method.is_match(&format!("/v1internal:{m}")),
                "cloudcode method {m:?} can't be in a path"
            );
        }
        for p in &f.sign_in.paths {
            ensure!(
                p.path.starts_with('/'),
                "sign_in.paths: {:?} isn't a path",
                p.path
            );
            ensure!(
                p.host == p.host.to_ascii_lowercase(),
                "sign_in.paths: {:?} isn't lowercase",
                p.host
            );
        }
        let get_only = f
            .get_only
            .iter()
            .map(|g| {
                Ok(GetOnly {
                    what: g.what.clone(),
                    host: anchored("get_only.host", &g.host)?,
                    path: anchored("get_only.path", &g.path)?,
                })
            })
            .collect::<anyhow::Result<_>>()?;
        let drive = f
            .drive
            .iter()
            .map(|d| {
                Ok(DrivePath {
                    host: anchored("drive.host", &d.host)?,
                    path: anchored("drive.path", &d.path)?,
                })
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Policy {
            agy: f.agy.version,
            checked: f.agy.checked,
            builds: f.agy.builds,
            google_domains: f.hosts.google_domains,
            cloudcode: anchored_set("hosts.cloudcode", &f.hosts.cloudcode)?,
            always_blocked_hosts: anchored_set("hosts.always_blocked", &f.hosts.always_blocked)?,
            colab: anchored_set("hosts.colab", &f.hosts.colab)?,
            method,
            always_blocked: f.cloudcode.always_blocked,
            content: f.cloudcode.content,
            forwarded: f.cloudcode.forwarded,
            sign_in_paths: f
                .sign_in
                .paths
                .into_iter()
                .map(|p| (p.host, p.path))
                .collect(),
            sign_in_hosts: anchored_set("sign_in.hosts", &f.sign_in.hosts)?,
            get_only,
            drive,
            telemetry: f.telemetry,
        })
    }
}

/// The files together: one policy per agy version, one version per binary.
fn check_set(ps: &[Policy]) -> anyhow::Result<()> {
    ensure!(!ps.is_empty(), "no policy files");
    let mut versions = BTreeSet::new();
    let mut shas = BTreeSet::new();
    for p in ps {
        ensure!(versions.insert(&p.agy), "two files for agy {}", p.agy);
        for b in &p.builds {
            ensure!(
                shas.insert(&b.sha256),
                "agy binary {} is in two files",
                b.sha256
            );
        }
    }
    Ok(())
}

fn version_key(v: &str) -> Option<Vec<u64>> {
    v.split('.').map(|p| p.parse().ok()).collect()
}

fn is_anchored(p: &str) -> bool {
    p.starts_with('^') && p.ends_with('$') && !p.ends_with("\\$")
}

fn anchored(what: &str, p: &str) -> anyhow::Result<Regex> {
    ensure!(
        is_anchored(p),
        "{what}: {p:?} must start with ^ and end with $"
    );
    Regex::new(p).with_context(|| format!("{what}: {p:?}"))
}

fn anchored_set(what: &str, ps: &[String]) -> anyhow::Result<RegexSet> {
    for p in ps {
        anchored(what, p)?;
    }
    RegexSet::new(ps).with_context(|| what.to_string())
}

// ------------------------------------------------------------------ the file, as written

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema: u32,
    agy: Agy,
    telemetry: Telemetry,
    hosts: Hosts,
    cloudcode: Cloudcode,
    sign_in: SignIn,
    #[serde(default)]
    get_only: Vec<GetOnlyFile>,
    #[serde(default)]
    drive: Vec<DrivePathFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agy {
    version: String,
    checked: String,
    builds: Vec<Build>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hosts {
    google_domains: Vec<String>,
    cloudcode: Vec<String>,
    always_blocked: Vec<String>,
    colab: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cloudcode {
    method: String,
    always_blocked: BTreeSet<String>,
    content: BTreeSet<String>,
    forwarded: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignIn {
    paths: Vec<SignInPath>,
    hosts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignInPath {
    host: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetOnlyFile {
    what: String,
    host: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DrivePathFile {
    host: String,
    path: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = include_str!("../../policies/agy-1.5.21.toml");

    #[test]
    fn the_embedded_files_are_read() {
        let ps = all().unwrap();
        assert!(!ps.is_empty());
        assert_eq!(Policy::latest().agy, ps.last().unwrap().agy);
    }

    #[test]
    fn verified_builds() {
        let sha = "ca79492ae5ff167733fd08caa2fe41922fbe289bee80cdbd00f266fe981151f6";
        assert_eq!(verified_version(sha), Some("1.5.21"));
        assert_eq!(verified_version(&sha.to_uppercase()), Some("1.5.21"));
        assert_eq!(verified_version(&"0".repeat(64)), None);
        assert_eq!(verified_version(""), None);
        assert!(agy_verified().contains(&(sha, "1.5.21")));
        assert_eq!(for_version("1.5.21").unwrap().agy, "1.5.21");
    }

    #[test]
    fn mistakes_are_refused() {
        assert!(Policy::parse(BASE).is_ok());
        let bad = [
            // an unanchored pattern would match anywhere in a host
            (r"'^play\.googleapis\.com$'", r"'play\.googleapis\.com'"),
            // a misspelt key is a rule that's missing
            ("enabled_field =", "enabled_fiel ="),
            // a method on two lists
            (
                r#""streamGenerateContent", "generateContent","#,
                r#""streamGenerateContent", "loadCodeAssist","#,
            ),
            // the settings method is checked on its own, never just forwarded
            (
                r#""loadCodeAssist", "fetchUserInfo","#,
                r#""loadCodeAssist", "fetchUserInfo", "setUserSettings","#,
            ),
            // the check's answer has to come back
            (
                r#""loadCodeAssist", "fetchUserInfo","#,
                r#""loadCodeAssist","#,
            ),
            ("schema = 1", "schema = 2"),
            ("ca79492ae5ff", "CA79492AE5FF"),
        ];
        for (from, to) in bad {
            assert!(BASE.contains(from), "{from}");
            let text = BASE.replacen(from, to, 1);
            assert!(Policy::parse(&text).is_err(), "accepted with {to}");
        }
    }

    #[test]
    fn google_domains_match_names_under_them_only() {
        let p = Policy::latest();
        assert!(p.is_google("google.com"));
        assert!(p.is_google("www.google.com"));
        assert!(p.is_google("x.goog"));
        assert!(!p.is_google("notgoogle.com"));
        assert!(!p.is_google("google.com.example.org"));
    }
}
