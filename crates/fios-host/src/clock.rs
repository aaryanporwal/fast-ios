//! The current time, replaceable in tests (fios-fake installs a manual clock).

use std::future::Future;
use std::sync::Arc;

use fios_core::Date;

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Date;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Date {
        chrono::Utc::now()
    }
}

tokio::task_local! {
    static CLOCK: Arc<dyn Clock>;
}

/// Now, from the task's clock (the system clock unless a test set one).
pub fn now() -> Date {
    CLOCK.try_with(|c| c.now()).unwrap_or_else(|_| chrono::Utc::now())
}

/// Runs `fut` with `clock` answering [`now`].
pub async fn with_clock<F: Future>(clock: Arc<dyn Clock>, fut: F) -> F::Output {
    CLOCK.scope(clock, fut).await
}
