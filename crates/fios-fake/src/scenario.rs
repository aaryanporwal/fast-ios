//! Seeded scenarios: a random but reproducible sequence of things that
//! happen to a Mac (simulators created, booted, deleted; /private/var/tmp
//! wiped; boots failing; tools slow), interleaved with the code under test.
//!
//! ```ignore
//! for seed in fios_fake::scenario::seeds(50) {
//!     let mac = FakeMac::builder().seed(seed).timings(Timings::instant()).build();
//!     let scenario = Scenario::generate(seed, &ScenarioConfig::default());
//!     let trace = scenario.run(&mac, |mac, _step| async move { /* let the system react */ }).await;
//!     assert!(invariant_holds(&mac), "{}", trace.replay_hint());
//! }
//! ```
//!
//! The same seed always generates the same steps, and with the same code
//! under test produces the same trace and digest. A failing seed is replayed
//! with `FIOS_FAKE_SEED=<seed> cargo test …`.

use std::future::Future;
use std::time::Duration;

use rand::{RngExt, SeedableRng};
use rand_pcg::Pcg64;
use serde::Serialize;

use crate::faults::{Action, Matcher, Target, Trigger};
use crate::spawner::FakeMac;
use crate::world::WorldSnapshot;

/// One thing that happens to the Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// A person or Xcode creates a simulator (in XCTestDevices when
    /// `xctest`, as parallel testing does).
    CreateDevice {
        name: String,
        device_type: String,
        xctest: bool,
    },
    /// `simctl clone` of the `pick`-th simulator.
    CloneDevice {
        pick: u32,
    },
    BootDevice {
        pick: u32,
    },
    ShutdownDevice {
        pick: u32,
    },
    /// Deleted by a person or Xcode.
    DeleteDevice {
        pick: u32,
    },
    /// macOS empties /private/var/tmp: overrides are lost.
    WipeVarTmp,
    /// The Mac restarts.
    RebootMac,
    /// The next `count` boots fail.
    FailNextBoots {
        count: u32,
    },
    /// The next boot never finishes.
    HangNextBoot,
    /// The next run of `tool` takes `millis` longer.
    SlowTool {
        tool: String,
        millis: u64,
    },
    /// The next run of `tool` that names a simulator deletes it while it runs.
    DeleteDuring {
        tool: String,
    },
    /// Time passes.
    Wait {
        millis: u64,
    },
}

/// What a step did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepRecord {
    pub index: usize,
    pub step: Step,
    pub outcome: String,
}

/// How scenarios are generated.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioConfig {
    pub steps: usize,
    /// Share of steps that are faults (failures, wipes, slow tools,
    /// deletions mid-operation) rather than ordinary use.
    pub fault_rate: f64,
    /// Include Mac restarts among the faults.
    pub reboots: bool,
    /// Longest `Wait`, in milliseconds.
    pub max_wait_ms: u64,
}

impl Default for ScenarioConfig {
    fn default() -> Self {
        Self { steps: 40, fault_rate: 0.25, reboots: true, max_wait_ms: 60_000 }
    }
}

/// A generated sequence of steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Scenario {
    pub seed: u64,
    pub steps: Vec<Step>,
}

const DEVICE_TYPES: &[&str] = &["iPhone 18 Pro", "iPhone 18", "iPhone 17 Pro", "iPad Air 11-inch (M4)"];
const SLOW_TOOLS: &[&str] = &["simctl", "xcodebuild", "launchctl"];

impl Scenario {
    /// Generates steps from `seed`. Pure: the same seed and config always
    /// give the same steps.
    pub fn generate(seed: u64, config: &ScenarioConfig) -> Self {
        let mut rng = Pcg64::seed_from_u64(seed ^ 0x5eed_5cea_a710_0000);
        let mut steps = Vec::with_capacity(config.steps);
        let mut created = 0u32;
        for _ in 0..config.steps {
            let fault = rng.random_bool(config.fault_rate.clamp(0.0, 1.0));
            let step = if fault {
                match rng.random_range(0..if config.reboots { 7 } else { 6 }) {
                    0 => Step::WipeVarTmp,
                    1 => Step::FailNextBoots { count: rng.random_range(1..3) },
                    2 => Step::HangNextBoot,
                    3 => Step::SlowTool {
                        tool: SLOW_TOOLS[rng.random_range(0..SLOW_TOOLS.len())].into(),
                        millis: rng.random_range(500..20_000),
                    },
                    4 => Step::DeleteDuring { tool: if rng.random_bool(0.5) { "simctl" } else { "xcodebuild" }.into() },
                    5 => Step::DeleteDevice { pick: rng.random() },
                    _ => Step::RebootMac,
                }
            } else {
                match rng.random_range(0..10) {
                    0..=2 => {
                        created += 1;
                        let ty = DEVICE_TYPES[rng.random_range(0..DEVICE_TYPES.len())];
                        Step::CreateDevice {
                            name: format!("{ty} #{created}"),
                            device_type: ty.into(),
                            xctest: rng.random_bool(0.2),
                        }
                    }
                    3..=4 => Step::BootDevice { pick: rng.random() },
                    5..=6 => Step::ShutdownDevice { pick: rng.random() },
                    7 => Step::CloneDevice { pick: rng.random() },
                    _ => Step::Wait { millis: rng.random_range(100..config.max_wait_ms.max(101)) },
                }
            };
            steps.push(step);
        }
        Self { seed, steps }
    }

    /// Applies one step to the Mac and says what happened.
    pub fn apply(mac: &FakeMac, step: &Step) -> String {
        let pick = |p: u32, booted: Option<bool>| -> Option<String> {
            let mut all: Vec<_> = mac
                .devices()
                .into_iter()
                .filter(|d| booted.is_none_or(|b| d.is_booted() == b))
                .map(|d| d.udid)
                .collect();
            all.sort();
            (!all.is_empty()).then(|| all[p as usize % all.len()].clone())
        };
        match step {
            Step::CreateDevice { name, device_type, xctest } => {
                let set = xctest.then(|| mac.xctest_set());
                match mac.try_add_device(set.as_deref(), name, device_type, None) {
                    Ok(u) => format!("created {u}"),
                    Err(e) => format!("create failed: {}", e.stderr.trim()),
                }
            }
            Step::CloneDevice { pick: p } => match pick(*p, Some(false)) {
                Some(u) => match mac.clone_device(&u, &format!("clone of {u}"), None) {
                    Ok(n) => format!("cloned {u} to {n}"),
                    Err(e) => format!("clone failed: {}", e.stderr.trim()),
                },
                None => "no stopped simulator to clone".into(),
            },
            Step::BootDevice { pick: p } => match pick(*p, Some(false)) {
                Some(u) => match mac.boot(&u) {
                    Ok(()) => format!("booted {u}"),
                    Err(e) => format!("boot of {u} failed: {}", e.stderr.trim()),
                },
                None => "no stopped simulator to boot".into(),
            },
            Step::ShutdownDevice { pick: p } => match pick(*p, Some(true)) {
                Some(u) => match mac.shutdown(&u) {
                    Ok(()) => format!("shut down {u}"),
                    Err(e) => format!("shutdown of {u} failed: {}", e.stderr.trim()),
                },
                None => "no running simulator to shut down".into(),
            },
            Step::DeleteDevice { pick: p } => match pick(*p, None) {
                Some(u) => match mac.delete(&u) {
                    Ok(()) => format!("deleted {u}"),
                    Err(e) => format!("delete of {u} failed: {}", e.stderr.trim()),
                },
                None => "no simulator to delete".into(),
            },
            Step::WipeVarTmp => {
                mac.wipe_var_tmp();
                "emptied /private/var/tmp".into()
            }
            Step::RebootMac => {
                mac.reboot_mac();
                "restarted the Mac".into()
            }
            Step::FailNextBoots { count } => {
                mac.fail_boots("*", *count);
                format!("the next {count} boot(s) fail")
            }
            Step::HangNextBoot => {
                mac.hang_boots("*", 1);
                "the next boot hangs".into()
            }
            Step::SlowTool { tool, millis } => {
                mac.add_trigger(Trigger::new(Matcher::tool(tool), Action::Delay(Duration::from_millis(*millis))));
                format!("the next {tool} run takes {millis} ms longer")
            }
            Step::DeleteDuring { tool } => {
                mac.add_trigger(Trigger::new(
                    Matcher::tool(tool).with_args(&[]),
                    Action::DeleteDeviceAfter(Target::Command),
                ));
                format!("the next {tool} run deletes its simulator mid-run")
            }
            Step::Wait { millis } => format!("waited {millis} ms"),
        }
    }

    /// Runs every step against `mac`, letting the code under test react
    /// after each one (`react` gets the step's index and the step).
    /// `Wait` steps sleep on tokio's clock (instant under paused time).
    pub async fn run<F, Fut>(&self, mac: &FakeMac, mut react: F) -> Trace
    where
        F: FnMut(usize, Step) -> Fut,
        Fut: Future<Output = ()>,
    {
        let mut records = Vec::with_capacity(self.steps.len());
        for (index, step) in self.steps.iter().enumerate() {
            let outcome = Self::apply(mac, step);
            tracing::debug!(seed = self.seed, index, ?step, outcome, "scenario step");
            if let Step::Wait { millis } = step {
                tokio::time::sleep(Duration::from_millis(*millis)).await;
            }
            react(index, step.clone()).await;
            records.push(StepRecord { index, step: step.clone(), outcome });
        }
        Trace { seed: self.seed, steps: records, world: mac.snapshot(), digest: mac.digest() }
    }
}

/// What a scenario run did, for assertions and for reproducing a failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trace {
    pub seed: u64,
    pub steps: Vec<StepRecord>,
    pub world: WorldSnapshot,
    /// [`FakeMac::digest`] at the end: equal for equal runs.
    pub digest: String,
}

impl Trace {
    /// How to run this scenario again.
    pub fn replay_hint(&self) -> String {
        format!("replay with FIOS_FAKE_SEED={} (digest {})", self.seed, &self.digest[..12.min(self.digest.len())])
    }

    /// The steps and outcomes, one per line.
    pub fn log(&self) -> String {
        self.steps.iter().map(|r| format!("{:3} {:?} -> {}\n", r.index, r.step, r.outcome)).collect()
    }
}

/// The seeds a property test should try: `0..n`, or only `FIOS_FAKE_SEED`
/// when it is set (to replay a failure).
pub fn seeds(n: u64) -> Vec<u64> {
    match std::env::var("FIOS_FAKE_SEED").ok().and_then(|s| s.parse().ok()) {
        Some(seed) => vec![seed],
        None => (0..n).collect(),
    }
}
