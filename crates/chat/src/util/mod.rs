//! Small things the rest of the crate shares: Python-compatible formatting ([`py`]), the
//! randomness the runner draws on ([`Random`]) and local-time formatting.

pub mod py;

use chrono::{Local, TimeZone};

/// Where the runner's randomness comes from (the jitter of retry waits), so tests can fix it.
pub trait Random: Send + Sync + 'static {
    /// A number in `[0, 1)`.
    fn unit(&self) -> f64;

    /// A number in `[lo, hi)`, as Python's `random.uniform`.
    fn uniform(&self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

/// The thread's random generator.
#[derive(Debug, Default, Clone, Copy)]
pub struct ThreadRandom;

impl Random for ThreadRandom {
    fn unit(&self) -> f64 {
        rand::random::<f64>()
    }
}

/// Always the same number, for tests.
#[derive(Debug, Clone, Copy)]
pub struct FixedRandom(pub f64);

impl Random for FixedRandom {
    fn unit(&self) -> f64 {
        self.0
    }
}

/// A moment (seconds since the epoch) as local time, formatted with `strftime` codes.
pub fn local_format(ts: f64, fmt: &str) -> String {
    match Local.timestamp_opt(ts.floor() as i64, 0) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => {
            t.format(fmt).to_string()
        }
        chrono::LocalResult::None => String::new(),
    }
}

/// Python's `datetime.fromtimestamp(ts, timezone.utc).isoformat()`: microseconds only when
/// there are any.
pub fn utc_isoformat(ts: f64) -> String {
    let secs = ts.floor() as i64;
    let micros = ((ts - ts.floor()) * 1_000_000.0).round() as u32;
    let (secs, micros) = if micros >= 1_000_000 {
        (secs + 1, 0)
    } else {
        (secs, micros)
    };
    match chrono::Utc.timestamp_opt(secs, micros * 1000) {
        chrono::LocalResult::Single(t) => {
            if micros == 0 {
                t.format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
            } else {
                t.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string()
            }
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_like_python() {
        assert_eq!(utc_isoformat(0.0), "1970-01-01T00:00:00+00:00");
        assert_eq!(utc_isoformat(1.5), "1970-01-01T00:00:01.500000+00:00");
        assert_eq!(FixedRandom(0.5).uniform(0.8, 1.2), 1.0);
    }
}
