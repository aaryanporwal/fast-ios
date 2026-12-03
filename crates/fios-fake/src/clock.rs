//! Clocks for tests, implementing `fios_host::clock::Clock`.
//!
//! - [`ManualClock`] moves only when the test says so.
//! - [`TokioClock`] follows tokio's clock from a fixed start. Under
//!   `#[tokio::test(start_paused = true)]` tokio's clock jumps straight to
//!   the next timer, so a daemon loop that sleeps 30 s runs instantly and
//!   still reads dates 30 s apart: dates and timers agree, deterministically.

use std::sync::Mutex;
use std::time::Duration;

use fios_core::Date;
use fios_host::clock::Clock;

/// 2026-12-03T05:00:00Z, the default start of every fake clock.
pub fn epoch() -> Date {
    fios_core::json::date::parse("2026-12-03T05:00:00Z").expect("valid date")
}

/// A clock that only moves with [`ManualClock::advance`] or [`ManualClock::set`].
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<Date>,
}

impl ManualClock {
    pub fn new(start: Date) -> Self {
        Self { now: Mutex::new(start) }
    }

    /// Starts at [`epoch`].
    pub fn at_epoch() -> Self {
        Self::new(epoch())
    }

    pub fn advance(&self, by: Duration) -> Date {
        let mut now = self.now.lock().expect("clock lock");
        *now += chrono::Duration::from_std(by).unwrap_or_else(|_| chrono::Duration::zero());
        *now
    }

    pub fn set(&self, to: Date) {
        *self.now.lock().expect("clock lock") = to;
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::at_epoch()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Date {
        *self.now.lock().expect("clock lock")
    }
}

/// `start` plus the time tokio's clock moved since this clock was made.
/// Must be created inside a tokio runtime.
#[derive(Debug)]
pub struct TokioClock {
    start: Date,
    origin: tokio::time::Instant,
}

impl TokioClock {
    pub fn new(start: Date) -> Self {
        Self { start, origin: tokio::time::Instant::now() }
    }

    pub fn at_epoch() -> Self {
        Self::new(epoch())
    }
}

impl Clock for TokioClock {
    fn now(&self) -> Date {
        let elapsed = tokio::time::Instant::now().saturating_duration_since(self.origin);
        self.start + chrono::Duration::from_std(elapsed).unwrap_or_else(|_| chrono::Duration::zero())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn manual_clock_moves_only_when_told() {
        let c = ManualClock::at_epoch();
        assert_eq!(c.now(), epoch());
        c.advance(Duration::from_secs(90));
        assert_eq!(fios_core::json::date::format(&c.now()), "2026-12-03T05:01:30Z");
        c.set(epoch());
        assert_eq!(c.now(), epoch());
    }

    #[tokio::test(start_paused = true)]
    async fn tokio_clock_follows_paused_time() {
        let c = TokioClock::at_epoch();
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert_eq!(fios_core::json::date::format(&c.now()), "2026-12-03T05:00:30Z");
    }

    #[tokio::test]
    async fn installs_as_the_task_clock() {
        let c: Arc<dyn Clock> = Arc::new(ManualClock::at_epoch());
        let now = fios_host::clock::with_clock(c, async { fios_host::clock::now() }).await;
        assert_eq!(now, epoch());
    }
}
