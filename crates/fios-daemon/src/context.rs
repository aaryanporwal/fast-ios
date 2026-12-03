//! The host the daemon's work runs against.
//!
//! `fios_host::shell::run` and `fios_host::clock::now` read task-locals,
//! and task-locals do not cross `spawn`. The daemon spawns a task per
//! connection, per request and per background job, so it re-applies the
//! spawner and clock to each one. In production both are `None` (the real
//! host); tests put a fios-fake Mac here.

use std::future::Future;
use std::sync::Arc;

use fios_host::clock::Clock;
use fios_host::shell::Spawner;

#[derive(Clone, Default)]
pub struct HostContext {
    pub spawner: Option<Arc<dyn Spawner>>,
    pub clock: Option<Arc<dyn Clock>>,
}

impl HostContext {
    /// The real host.
    pub fn real() -> Self {
        Self::default()
    }

    pub fn new(spawner: Arc<dyn Spawner>, clock: Arc<dyn Clock>) -> Self {
        Self { spawner: Some(spawner), clock: Some(clock) }
    }

    /// Runs `fut` with this context's spawner and clock.
    pub async fn scope<F: Future>(&self, fut: F) -> F::Output {
        match (&self.spawner, &self.clock) {
            (Some(s), Some(c)) => {
                fios_host::clock::with_clock(c.clone(), fios_host::shell::with_spawner(s.clone(), fut)).await
            }
            (Some(s), None) => fios_host::shell::with_spawner(s.clone(), fut).await,
            (None, Some(c)) => fios_host::clock::with_clock(c.clone(), fut).await,
            (None, None) => fut.await,
        }
    }

    /// Now, from this context's clock.
    pub fn now(&self) -> fios_core::Date {
        match &self.clock {
            Some(c) => c.now(),
            None => fios_host::clock::now(),
        }
    }

    /// `tokio::task::spawn_local`, scoped. Must run inside a `LocalSet`
    /// (the daemon's `serve` provides one).
    pub fn spawn_local<F>(&self, fut: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + 'static,
        F::Output: 'static,
    {
        let me = self.clone();
        tokio::task::spawn_local(async move { me.scope(fut).await })
    }
}

impl std::fmt::Debug for HostContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostContext")
            .field("spawner", &self.spawner.as_ref().map(|_| "custom"))
            .field("clock", &self.clock.as_ref().map(|_| "custom"))
            .finish()
    }
}
