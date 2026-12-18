//! Failures and limits: what an error text means, how long to wait before the next try, how
//! many tries each kind gets, and the usage limits the sites report.
//!
//! - [`classify`] reads a site's error text ("Model unavailable", "quota exceeded", ...).
//! - [`backoff`] is the wait after a failed try: exponential, with jitter, from a longer start
//!   for rate limits. [`try_limit`] is how many tries a kind gets.
//! - [`parse_reset`] reads when a usage limit resets from what the site says ("resets in 5
//!   hours", "until 7:48 PM", "Resets Dec 8 at 11:48 PM"), in local time, as the browser shows.
//! - [`UsageLimits`] keeps the limits per site and Google account (kv `limits`), so a limit on
//!   one site (or account) never holds up the other.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::accounts::active_account;
use crate::extension::Kind;
use crate::settings::RunnerSettings;

/// Order matters: the first pattern that matches wins.
static ERROR_PATTERNS: LazyLock<Vec<(Kind, Regex)>> = LazyLock::new(|| {
    [
        (
            Kind::RateLimit,
            r"quota|rate.?limit|resource.?exhausted|\b429\b|too many requests|limit (?:has been |was )?(?:reached|exceeded)|exceeded .*limit|reached (?:your|the|a) [\w\s-]{0,30}limit|(?:usage|daily|weekly|hourly|plan) limits?\b|limit resets",
        ),
        (Kind::Blocked, r"\bblocked\b|safety|recitation|prohibited|not permitted|harm category"),
        (
            Kind::Unavailable,
            r"unavailable|overloaded|\b50[0234]\b|internal error|try again|something went wrong|failed to (?:generate|run|fetch|load|get)|server error|capacity|\bbusy\b|an error (?:has )?occurred|error occurred|unexpected error|model is not",
        ),
        (Kind::Network, r"network|connection|offline|timed? ?out|disconnected|\breset\b|abort"),
    ]
    .into_iter()
    .map(|(k, p)| (k, Regex::new(&format!("(?i){p}")).unwrap()))
    .collect()
});

/// What kind of failure a site's error text describes, if any.
pub fn classify(text: &str) -> Option<Kind> {
    if text.is_empty() {
        return None;
    }
    ERROR_PATTERNS
        .iter()
        .find(|(_, re)| re.is_match(text))
        .map(|(k, _)| k.clone())
}

/// How long to wait after failed try number `tries` of this kind: the base (longer for rate
/// limits) doubling each try, capped, times `jitter` (drawn from 0.8 to 1.2).
pub fn backoff(tries: i64, kind: &Kind, cfg: &RunnerSettings, jitter: f64) -> f64 {
    let base = if *kind == Kind::RateLimit {
        cfg.rate_limit_base
    } else {
        cfg.backoff_base
    } as f64;
    let exp = (tries - 1).clamp(0, 62) as i32;
    (cfg.backoff_max as f64).min(base * 2f64.powi(exp)) * jitter
}

/// How many tries a kind of failure gets: settings the site refuses, answers that can't be read,
/// function loops and a model the site switched by itself fail at once; blocked answers get a
/// second chance; the rest `max_tries`.
pub fn try_limit(kind: &Kind, cfg: &RunnerSettings) -> i64 {
    match kind {
        Kind::Config | Kind::Unreadable | Kind::Functions | Kind::ModelSwitched => 1,
        Kind::Blocked => cfg.max_tries.min(2),
        _ => cfg.max_tries,
    }
}

/// The wait after a try that had nothing to run on (no tab, no extension).
pub fn waiting_delay(failures_in_row: u32) -> f64 {
    (5.0 * failures_in_row as f64).min(60.0)
}

// ------------------------------------------------------------ reset times

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

static WORDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"reset|until|try again|available|refresh|limit").unwrap());
static IN_HOURS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bin\s+(?:about\s+|roughly\s+|~)?([0-9]+)\s*(?:hours?|hrs?|h)\b(?:\s*(?:and\s*)?([0-9]+)\s*(?:minutes?|mins?|m)\b)?")
        .unwrap()
});
static IN_MINUTES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bin\s+(?:about\s+|roughly\s+|~)?([0-9]+)\s*(?:minutes?|mins?)\b").unwrap()
});
static IN_DAYS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bin\s+(?:about\s+)?([0-9]+)\s*days?\b").unwrap());
static AT_12H: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+([0-9]{1,2})(?:,?\s*([0-9]{4}))?\s*(?:at|,)?\s*)?\b([0-9]{1,2})(?::([0-9]{2}))?\s*([ap])\.?\s?m\b",
    )
    .unwrap()
});
static AT_24H: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:\b(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+([0-9]{1,2})\s*(?:at|,)?\s*)?\b(?:at|until|by)\s+([0-9]{1,2}):([0-9]{2})\b",
    )
    .unwrap()
});

/// When a usage limit resets, from what the site says, in local time. None when the text names
/// no time.
pub fn parse_reset(text: &str, now: f64) -> Option<f64> {
    parse_reset_in(text, now, &Local)
}

/// [`parse_reset`] in a time zone of your choice (tests use a fixed one).
pub fn parse_reset_in<Tz: TimeZone>(text: &str, now: f64, tz: &Tz) -> Option<f64> {
    let t = text.to_lowercase().replace(['\u{202f}', '\u{a0}'], " ");
    if !WORDS.is_match(&t) {
        return None;
    }
    let num = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<i64>().ok());
    if let Some(c) = IN_HOURS.captures(&t) {
        return Some(now + (num(&c, 1)? * 3600 + num(&c, 2).unwrap_or(0) * 60) as f64);
    }
    if let Some(c) = IN_MINUTES.captures(&t) {
        return Some(now + (num(&c, 1)? * 60) as f64);
    }
    if let Some(c) = IN_DAYS.captures(&t) {
        return Some(now + (num(&c, 1)? * 86400) as f64);
    }
    let (hour, minute, month, day, year) = if let Some(c) = AT_12H.captures(&t) {
        let pm = c.get(6).map(|m| m.as_str()) == Some("p");
        let hour = num(&c, 4)? % 12 + if pm { 12 } else { 0 };
        let month = c.get(1).map(|m| m.as_str().to_string());
        (hour, num(&c, 5).unwrap_or(0), month, num(&c, 2), num(&c, 3))
    } else {
        let c = AT_24H.captures(&t)?;
        (
            num(&c, 3)?,
            num(&c, 4)?,
            c.get(1).map(|m| m.as_str().to_string()),
            num(&c, 2),
            None,
        )
    };
    if hour > 23 || minute > 59 {
        return None;
    }
    let base = local_naive(now, tz)?;
    let when = if let Some(month) = month {
        let m = MONTHS.iter().position(|x| month.starts_with(x))? as u32 + 1;
        let y = year.unwrap_or(base.year() as i64) as i32;
        let day = day? as u32;
        let at = |y: i32| {
            NaiveDate::from_ymd_opt(y, m, day)
                .and_then(|d| d.and_hms_opt(hour as u32, minute as u32, 0))
        };
        let mut when = at(y)?;
        if year.is_none() && when < base - Duration::days(1) {
            when = at(y + 1)?;
        }
        when
    } else {
        let mut when = base.date().and_hms_opt(hour as u32, minute as u32, 0)?;
        if when <= base - Duration::minutes(1) {
            when += Duration::days(1);
        }
        when
    };
    timestamp_of(&when, tz)
}

fn local_naive<Tz: TimeZone>(ts: f64, tz: &Tz) -> Option<NaiveDateTime> {
    let secs = ts.floor() as i64;
    let nanos = ((ts - ts.floor()) * 1e9) as u32;
    Some(tz.timestamp_opt(secs, nanos).single()?.naive_local())
}

fn timestamp_of<Tz: TimeZone>(when: &NaiveDateTime, tz: &Tz) -> Option<f64> {
    // A wall-clock time that doesn't exist (the hour skipped in spring) is taken an hour later,
    // as the browser would show it.
    let t = tz.from_local_datetime(when).earliest().or_else(|| {
        tz.from_local_datetime(&(*when + Duration::hours(1)))
            .earliest()
    })?;
    Some(t.timestamp() as f64)
}

/// "in 3 h 12 min (at 19:48)" for a reset time; the day is added when it isn't today.
pub fn when_text(ts: f64, now: f64) -> String {
    when_text_in(ts, now, &Local)
}

pub fn when_text_in<Tz: TimeZone>(ts: f64, now: f64, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let left = (ts - now).max(0.0) as i64;
    let (d, h, m) = (left / 86400, (left % 86400) / 3600, (left % 3600) / 60);
    let span = if d > 0 {
        format!("{d} d {h} h")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else {
        format!("{} min", m.max(1))
    };
    let (Some(at), Some(today)) = (local_naive(ts, tz), local_naive(now, tz)) else {
        return format!("in {span}");
    };
    let day = if at.date() == today.date() {
        String::new()
    } else {
        at.format(" %b %d").to_string()
    };
    format!("in {span} (at {:02}:{:02}{day})", at.hour(), at.minute())
}

// ------------------------------------------------------------ usage limits

/// A usage limit a site reported.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub until: f64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub at: f64,
}

/// The usage limits, by site and account: `"gemini"` without accounts, `"gemini/u/1"` with.
/// Stored as the kv value `limits`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UsageLimits(pub BTreeMap<String, Limit>);

impl UsageLimits {
    /// Where a site's limit is kept for the account chats run on now (or account `n`).
    pub fn key(provider: &str, cfg: &RunnerSettings, n: Option<i64>) -> String {
        match n.or_else(|| active_account(cfg).map(|a| a.n)) {
            Some(n) => format!("{provider}/u/{n}"),
            None => provider.to_string(),
        }
    }

    /// The limits still in force for the account chats run on now (or account `n`), by site,
    /// each with its reset as text (`"when"`).
    pub fn active(
        &self,
        providers: &[&str],
        cfg: &RunnerSettings,
        n: Option<i64>,
        now: f64,
    ) -> Map<String, Value> {
        let mut out = Map::new();
        for p in providers {
            if let Some(v) = self.0.get(&Self::key(p, cfg, n)).filter(|v| v.until > now) {
                let mut j = serde_json::to_value(v).unwrap_or(json!({}));
                j["when"] = Value::String(when_text(v.until, now));
                out.insert(p.to_string(), j);
            }
        }
        out
    }

    /// Records a limit until `until`, or clears it (None, or a time already past).
    pub fn set(&mut self, key: String, until: Option<f64>, reason: &str, now: f64) {
        match until {
            Some(until) if until > now => {
                self.0.insert(
                    key,
                    Limit {
                        until,
                        reason: reason.chars().take(300).collect(),
                        at: now,
                    },
                );
            }
            _ => {
                self.0.remove(&key);
            }
        }
    }

    pub fn until(&self, key: &str) -> Option<f64> {
        self.0.get(key).map(|l| l.until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    // Sunday 2025-12-14 10:00:00 UTC.
    const NOW: f64 = 1_765_706_400.0;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> f64 {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
            .timestamp() as f64
    }

    #[test]
    fn the_fixed_moment_is_what_the_tests_think() {
        assert_eq!(utc(2025, 12, 14, 10, 0), NOW);
    }

    #[test]
    fn reset_in_a_span() {
        let p = |s: &str| parse_reset_in(s, NOW, &Utc);
        assert_eq!(p("Your limit resets in 5 hours"), Some(NOW + 5.0 * 3600.0));
        assert_eq!(
            p("try again in 3 hr 20 min"),
            Some(NOW + 3.0 * 3600.0 + 1200.0)
        );
        assert_eq!(p("Try again in about 2h and 5m"), Some(NOW + 7500.0));
        assert_eq!(p("limit: try again in 45 minutes"), Some(NOW + 2700.0));
        assert_eq!(p("available again in 2 days"), Some(NOW + 2.0 * 86400.0));
        assert_eq!(p("Something went wrong"), None);
        assert_eq!(p("in 5 hours"), None, "no word about a reset or a limit");
        assert_eq!(p(""), None);
    }

    #[test]
    fn reset_at_a_time_of_day() {
        let p = |s: &str| parse_reset_in(s, NOW, &Utc);
        assert_eq!(p("Resets at 7:48 PM"), Some(utc(2025, 12, 14, 19, 48)));
        assert_eq!(
            p("resets at 7:48\u{202f}p.m."),
            Some(utc(2025, 12, 14, 19, 48))
        );
        // Earlier than now today: tomorrow.
        assert_eq!(p("Resets at 9 AM"), Some(utc(2025, 12, 15, 9, 0)));
        assert_eq!(
            p("Limit reached until 19:48"),
            Some(utc(2025, 12, 14, 19, 48))
        );
        assert_eq!(p("resets at 12 am"), Some(utc(2025, 12, 15, 0, 0)));
        assert_eq!(p("resets at 12:30 pm"), Some(utc(2025, 12, 14, 12, 30)));
        assert_eq!(p("resets at 25:10"), None);
    }

    #[test]
    fn reset_on_a_day() {
        let p = |s: &str| parse_reset_in(s, NOW, &Utc);
        assert_eq!(
            p("Weekly limit · Resets Dec 18 at 11:48 PM"),
            Some(utc(2025, 12, 18, 23, 48))
        );
        // A day already past this year is next year's.
        assert_eq!(p("Resets Jan 2 at 9:00 am"), Some(utc(2026, 1, 2, 9, 0)));
        assert_eq!(
            p("Resets Dec 1, 2027 at 8 pm"),
            Some(utc(2027, 12, 1, 20, 0))
        );
        assert_eq!(p("Resets Feb 30 at 8 pm"), None);
    }

    #[test]
    fn reset_in_another_time_zone() {
        let cet = FixedOffset::east_opt(3600).unwrap();
        // 10:00 UTC is 11:00 there; 7:48 PM there is 18:48 UTC.
        assert_eq!(
            parse_reset_in("Resets at 7:48 PM", NOW, &cet),
            Some(utc(2025, 12, 14, 18, 48))
        );
        assert_eq!(
            when_text_in(utc(2025, 12, 14, 18, 48), NOW, &cet),
            "in 8 h 48 min (at 19:48)"
        );
        assert_eq!(when_text_in(NOW + 30.0, NOW, &Utc), "in 1 min (at 10:00)");
        assert_eq!(
            when_text_in(NOW + 2.0 * 86400.0 + 3600.0, NOW, &Utc),
            "in 2 d 1 h (at 11:00 Dec 16)"
        );
    }

    #[test]
    fn classified_errors() {
        assert_eq!(
            classify("You exceeded your current quota"),
            Some(Kind::RateLimit)
        );
        assert_eq!(classify("Daily limit reached"), Some(Kind::RateLimit));
        assert_eq!(classify("Content blocked for safety"), Some(Kind::Blocked));
        assert_eq!(
            classify("The model is overloaded. Try again later."),
            Some(Kind::Unavailable)
        );
        assert_eq!(classify("Network connection lost"), Some(Kind::Network));
        assert_eq!(classify("All good"), None);
        assert_eq!(classify(""), None);
    }

    #[test]
    fn backoff_doubles_with_jitter_and_a_cap() {
        let cfg = RunnerSettings::default(); // 5 s doubling to 300 s; rate limits from 60 s
        assert_eq!(backoff(1, &Kind::Unavailable, &cfg, 1.0), 5.0);
        assert_eq!(backoff(0, &Kind::Unavailable, &cfg, 1.0), 5.0);
        assert_eq!(backoff(3, &Kind::Unavailable, &cfg, 1.0), 20.0);
        assert_eq!(backoff(3, &Kind::Unavailable, &cfg, 0.8), 16.0);
        assert_eq!(backoff(10, &Kind::Network, &cfg, 1.2), 360.0);
        assert_eq!(backoff(1, &Kind::RateLimit, &cfg, 1.0), 60.0);
        assert_eq!(backoff(3, &Kind::RateLimit, &cfg, 1.0), 240.0);
        assert_eq!(backoff(200, &Kind::RateLimit, &cfg, 1.0), 300.0);
        assert_eq!(waiting_delay(1), 5.0);
        assert_eq!(waiting_delay(30), 60.0);
    }

    #[test]
    fn tries_per_kind() {
        let cfg = RunnerSettings {
            max_tries: 8,
            ..Default::default()
        };
        assert_eq!(try_limit(&Kind::Config, &cfg), 1);
        assert_eq!(try_limit(&Kind::Unreadable, &cfg), 1);
        assert_eq!(try_limit(&Kind::ModelSwitched, &cfg), 1);
        assert_eq!(try_limit(&Kind::Functions, &cfg), 1);
        assert_eq!(try_limit(&Kind::Blocked, &cfg), 2);
        assert_eq!(
            try_limit(
                &Kind::Blocked,
                &RunnerSettings {
                    max_tries: 1,
                    ..Default::default()
                }
            ),
            1
        );
        assert_eq!(try_limit(&Kind::Unavailable, &cfg), 8);
        assert_eq!(try_limit(&Kind::RateLimit, &cfg), 8);
    }

    #[test]
    fn limits_per_account() {
        let mut cfg = RunnerSettings::default();
        let mut l = UsageLimits::default();
        l.set(
            UsageLimits::key("gemini", &cfg, None),
            Some(NOW + 60.0),
            "full",
            NOW,
        );
        assert!(
            l.active(&["aistudio", "gemini"], &cfg, None, NOW)
                .contains_key("gemini")
        );
        cfg.chat_account = 1;
        assert_eq!(UsageLimits::key("gemini", &cfg, None), "gemini/u/1");
        assert!(
            l.active(&["gemini"], &cfg, None, NOW).is_empty(),
            "another account's limit"
        );
        l.set("gemini".into(), None, "", NOW);
        assert!(l.0.is_empty());
    }
}
