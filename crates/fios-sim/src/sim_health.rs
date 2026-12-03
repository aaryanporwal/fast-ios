//! The pool's handling of slow and broken simulators: the retry loop that
//! retires a broken simulator and tries another, the errors that carry a
//! simulator, and the memory sampler of bench's parallel rounds. The pure
//! rules ([`BootFailure`], [`Replacement`], [`boot_timeout`]) are
//! re-exported from [`fios_core::sim_health`].

pub use fios_core::sim_health::*;

use std::fmt;
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use fios_core::FiosError;
use fios_core::model::MemoryStatus;

/// A [`BootFailure`] with the simulator it happened on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootFailureContext {
    pub udid: String,
    pub adopted: bool,
    pub failure: BootFailure,
}

impl BootFailureContext {
    pub fn new(udid: impl Into<String>, adopted: bool, failure: BootFailure) -> Self {
        Self { udid: udid.into(), adopted, failure }
    }

    /// The [`Replacement`] for this failure: deleted unless adopted.
    pub fn replacement(&self) -> Replacement {
        Replacement {
            udid: self.udid.clone(),
            reason: self.failure.reason().to_string(),
            detail: self.failure.to_string(),
            deleted: should_delete(self.adopted),
        }
    }
}

impl fmt::Display for BootFailureContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Simulator {} {}", self.udid, self.failure)
    }
}

impl std::error::Error for BootFailureContext {}

impl From<BootFailureContext> for FiosError {
    fn from(c: BootFailureContext) -> Self {
        FiosError::Internal(c.to_string())
    }
}

/// Every attempt hit a broken simulator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolExhausted {
    pub replaced: Vec<Replacement>,
}

impl fmt::Display for PoolExhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reasons: Vec<&str> = self.replaced.iter().map(|r| r.reason.as_str()).collect();
        write!(
            f,
            "{} simulator(s) in a row failed to boot ({}). Run `fast-ios doctor`; if the runtime is broken, `xcodebuild -downloadPlatform iOS` reinstalls it.",
            self.replaced.len(),
            reasons.join(", ")
        )
    }
}

impl std::error::Error for PoolExhausted {}

impl From<PoolExhausted> for FiosError {
    fn from(e: PoolExhausted) -> Self {
        FiosError::Internal(e.to_string())
    }
}

/// How one attempt of [`with_replacement`] failed.
#[derive(Debug)]
pub enum AttemptError {
    /// A broken simulator: it is retired and the next attempt runs.
    Boot(BootFailureContext),
    /// Anything else: returned at once.
    Other(FiosError),
}

impl AttemptError {
    /// Wraps `error` for the simulator `udid`: a [`FiosError::Boot`] becomes
    /// [`AttemptError::Boot`], anything else [`AttemptError::Other`].
    pub fn on(udid: &str, adopted: bool, error: FiosError) -> Self {
        match error {
            FiosError::Boot(failure) => Self::Boot(BootFailureContext::new(udid, adopted, failure)),
            other => Self::Other(other),
        }
    }
}

impl From<FiosError> for AttemptError {
    fn from(e: FiosError) -> Self {
        Self::Other(e)
    }
}

impl From<BootFailureContext> for AttemptError {
    fn from(c: BootFailureContext) -> Self {
        Self::Boot(c)
    }
}

/// Why [`with_replacement`] gave up.
#[derive(Debug)]
pub enum ReplacementError {
    Exhausted(PoolExhausted),
    Other(FiosError),
}

impl fmt::Display for ReplacementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exhausted(e) => e.fmt(f),
            Self::Other(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ReplacementError {}

impl From<ReplacementError> for FiosError {
    fn from(e: ReplacementError) -> Self {
        match e {
            ReplacementError::Exhausted(x) => x.into(),
            ReplacementError::Other(x) => x,
        }
    }
}

/// Runs `attempt` (given the attempt number, from 1) up to `max_attempts`
/// times. An [`AttemptError::Boot`] calls `retire` (which removes that
/// simulator) and tries again; any other error is returned at once. Returns
/// the result and every replacement.
pub async fn with_replacement<T, A, AF, R, RF>(
    max_attempts: usize,
    mut attempt: A,
    mut retire: R,
) -> Result<(T, Vec<Replacement>), ReplacementError>
where
    A: FnMut(usize) -> AF,
    AF: Future<Output = Result<T, AttemptError>>,
    R: FnMut(BootFailureContext) -> RF,
    RF: Future<Output = Replacement>,
{
    let mut replaced = Vec::new();
    let mut n = 0;
    loop {
        n += 1;
        match attempt(n).await {
            Ok(v) => return Ok((v, replaced)),
            Err(AttemptError::Other(e)) => return Err(ReplacementError::Other(e)),
            Err(AttemptError::Boot(failed)) => {
                replaced.push(retire(failed).await);
                if n >= max_attempts {
                    return Err(ReplacementError::Exhausted(PoolExhausted { replaced }));
                }
            }
        }
    }
}

/// The lowest available memory and the worst pressure seen while a bench
/// round ran.
#[derive(Debug, Default)]
pub struct MemorySampler {
    seen: Mutex<Option<(i64, String)>>,
}

fn rank(pressure: &str) -> u8 {
    match pressure {
        "warning" => 1,
        "critical" => 2,
        _ => 0,
    }
}

impl MemorySampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Samples once a second until the future is dropped or its task aborted.
    pub async fn run(&self) {
        loop {
            self.record(&fios_host::memory::status());
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    pub fn record(&self, m: &MemoryStatus) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let (min_mb, worst) = seen.get_or_insert_with(|| (i64::MAX, "normal".to_string()));
        *min_mb = (*min_mb).min(m.available_mb);
        if rank(&m.pressure) > rank(worst) {
            *worst = m.pressure.clone();
        }
    }

    /// (lowest available MB, worst pressure), after one more sample.
    pub fn result(&self) -> (i64, String) {
        self.result_with(&fios_host::memory::status())
    }

    /// [`MemorySampler::result`] with the last sample given.
    pub fn result_with(&self, last: &MemoryStatus) -> (i64, String) {
        self.record(last);
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or((i64::MAX, "normal".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn memory(pressure: &str, available_mb: i64) -> MemoryStatus {
        MemoryStatus { available_mb, total_mb: 24576, pressure: pressure.into() }
    }

    /// A fake pool: hands out simulators in order; `broken` ones fail to boot.
    struct FakePool {
        order: Vec<&'static str>,
        broken: BTreeSet<&'static str>,
        next: AtomicUsize,
        retired: Mutex<Vec<String>>,
    }

    impl FakePool {
        fn new(order: &[&'static str], broken: &[&'static str]) -> Self {
            Self {
                order: order.to_vec(),
                broken: broken.iter().copied().collect(),
                next: AtomicUsize::new(0),
                retired: Mutex::new(Vec::new()),
            }
        }

        fn lease(&self) -> Result<String, AttemptError> {
            let udid = self.order[self.next.fetch_add(1, Ordering::SeqCst)];
            if self.broken.contains(udid) {
                return Err(BootFailureContext::new(
                    udid,
                    udid.starts_with("adopted"),
                    BootFailure::TimedOut { seconds: 180 },
                )
                .into());
            }
            Ok(udid.to_string())
        }

        fn retire(&self, f: BootFailureContext) -> Replacement {
            self.retired.lock().unwrap().push(f.udid.clone());
            f.replacement()
        }
    }

    #[test]
    fn boot_timeout_rules() {
        assert_eq!(boot_timeout(&memory("normal", 8000), 120.0), 120.0);
        assert_eq!(boot_timeout(&memory("warning", 8000), 120.0), 240.0);
        assert_eq!(boot_timeout(&memory("critical", 8000), 120.0), 360.0);
        assert_eq!(boot_timeout(&memory("normal", 1500), 120.0), 180.0);
        assert_eq!(boot_timeout(&memory("critical", 500), 300.0), 900.0);
        assert!(should_delete(false));
        assert!(!should_delete(true));
    }

    #[tokio::test]
    async fn replaces_broken() {
        let pool = FakePool::new(&["sim-a", "adopted-b", "sim-c"], &["sim-a", "adopted-b"]);
        let (udid, replaced) =
            with_replacement(3, |_| async { pool.lease() }, |f| async { pool.retire(f) }).await.unwrap();
        assert_eq!(udid, "sim-c");
        assert_eq!(replaced.iter().map(|r| r.udid.as_str()).collect::<Vec<_>>(), ["sim-a", "adopted-b"]);
        assert_eq!(replaced.iter().map(|r| r.deleted).collect::<Vec<_>>(), [true, false]);
        assert!(replaced.iter().all(|r| r.reason == "boot-timeout"));
        assert_eq!(*pool.retired.lock().unwrap(), ["sim-a", "adopted-b"]);
    }

    #[tokio::test]
    async fn exhausts() {
        let pool = FakePool::new(&["a", "b", "c", "d"], &["a", "b", "c", "d"]);
        let e = with_replacement(3, |_| async { pool.lease() }, |f| async { pool.retire(f) }).await.unwrap_err();
        let ReplacementError::Exhausted(e) = e else { panic!("expected PoolExhausted") };
        assert_eq!(e.replaced.iter().map(|r| r.udid.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert!(e.to_string().contains("fast-ios doctor"));
        assert!(
            e.to_string()
                .starts_with("3 simulator(s) in a row failed to boot (boot-timeout, boot-timeout, boot-timeout). ")
        );
        assert_eq!(pool.next.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn other_errors_pass_through() {
        let retired = AtomicUsize::new(0);
        let e = with_replacement(
            3,
            |_| async { Err::<String, _>(AttemptError::Other(FiosError::simulator("No available iOS runtime"))) },
            |f| {
                retired.fetch_add(1, Ordering::SeqCst);
                async move { f.replacement() }
            },
        )
        .await
        .unwrap_err();
        let ReplacementError::Other(e) = e else { panic!("expected the simulator error") };
        assert!(e.to_string().contains("runtime"));
        assert_eq!(retired.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn attempt_error_from_a_boot_failure() {
        let e = AttemptError::on("U", false, FiosError::Boot(BootFailure::BootFailed("x".into())));
        let AttemptError::Boot(c) = e else { panic!() };
        assert_eq!(c.to_string(), "Simulator U failed to boot: x");
        assert!(matches!(AttemptError::on("U", false, FiosError::app("y")), AttemptError::Other(_)));
    }

    #[test]
    fn reasons() {
        assert_eq!(BootFailure::TimedOut { seconds: 1 }.reason(), "boot-timeout");
        assert_eq!(BootFailure::BootFailed("x".into()).reason(), "boot-failed");
        assert_eq!(BootFailure::NotResponding("x".into()).reason(), "not-responding");
    }

    #[test]
    fn sampler_keeps_the_worst() {
        let s = MemorySampler::new();
        s.record(&memory("normal", 9000));
        s.record(&memory("critical", 7000));
        s.record(&memory("warning", 8000));
        assert_eq!(s.result_with(&memory("normal", 9500)), (7000, "critical".to_string()));
    }
}
