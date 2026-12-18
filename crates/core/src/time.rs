//! Time: seconds since the epoch as `f64`, as the data folder stores them, and a clock that
//! tests can replace.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Seconds since the epoch, with fractions.
pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// What code that waits or reads the time depends on, so tests can run it on a fake clock.
#[async_trait::async_trait]
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> f64;
    async fn sleep(&self, d: Duration);
}

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

#[async_trait::async_trait]
impl Clock for SystemClock {
    fn now(&self) -> f64 {
        now()
    }
    async fn sleep(&self, d: Duration) {
        tokio::time::sleep(d).await
    }
}
