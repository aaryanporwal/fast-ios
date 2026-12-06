//! [`MemoryEngine`]: an [`Engine`] with no simulators behind it.
//!
//! Simulators, leases and the pool live in memory, so the daemon, its
//! clients and the menu bar can be built and tested end to end before the
//! real engine exists, and so daemon tests do not depend on engine
//! behaviour. It follows every rule real engines must follow: it is
//! cancel-safe (a lease being prepared is undone when its request is
//! dropped), it reports what it changes as events, and it honours every
//! lease binding.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fios_core::model::{Lease, LeaseStatus, MemoryStatus, ProcessRef};
use fios_core::{FiosError, Result};
use fios_proto::event::{Event, LeaseEndReason, RepairOutcome, SimulatorMemory, SlimReason};
use fios_proto::message::Progress;
use fios_proto::request::*;
use fios_proto::response::*;
use fios_proto::view::{BoundTo, LeaseView, PoolConfig, SimulatorView};
use serde_json::json;

use crate::engine::{ConnectionInfo, Cx, EndedLease, Engine, MemoryReading, NewDevice, WorldScan};

const RUNTIME: &str = "com.apple.CoreSimulator.SimRuntime.iOS-27-0";
const DEVICE_TYPE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro";

#[derive(Default)]
struct State {
    simulators: Vec<SimulatorView>,
    leases: Vec<LeaseView>,
    pool: PoolConfig,
    next: u32,
    started: bool,
    stopped: bool,
    new_devices: Vec<NewDevice>,
    healing: BTreeSet<String>,
    repairs: Vec<serde_json::Value>,
}

/// An in-memory engine. Cheap to clone; clones share state, so a test can
/// keep one to inspect while the daemon owns another.
#[derive(Clone, Default)]
pub struct MemoryEngine {
    state: Arc<Mutex<State>>,
    boot_delay: Duration,
}

impl MemoryEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// How long a lease takes to "boot" its simulator. Lets tests cancel a
    /// request mid-way.
    pub fn with_boot_delay(mut self, d: Duration) -> Self {
        self.boot_delay = d;
        self
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds a simulator; returns its udid.
    pub fn add_simulator(&self, name: &str, booted: bool) -> String {
        let mut st = self.state();
        add(&mut st, name, booted, false)
    }

    pub fn simulators(&self) -> Vec<SimulatorView> {
        let st = self.state();
        with_leases(&st)
    }

    pub fn leases(&self) -> Vec<LeaseView> {
        self.state().leases.clone()
    }

    /// Changes a simulator's state behind the daemon's back (a crash, a
    /// boot from Xcode).
    pub fn set_state(&self, udid: &str, state: &str) {
        if let Some(s) = self.state().simulators.iter_mut().find(|s| s.udid == udid) {
            s.state = state.into();
        }
    }

    pub fn remove_simulator(&self, udid: &str) {
        self.state().simulators.retain(|s| s.udid != udid);
    }

    pub fn was_started(&self) -> bool {
        self.state().started
    }

    pub fn was_stopped(&self) -> bool {
        self.state().stopped
    }

    pub fn new_devices(&self) -> Vec<NewDevice> {
        self.state().new_devices.clone()
    }

    /// Simulators a heal task runs for now.
    pub fn healing(&self) -> Vec<String> {
        self.state().healing.iter().cloned().collect()
    }
}

fn add(st: &mut State, name: &str, booted: bool, from_pool: bool) -> String {
    st.next += 1;
    let udid = format!("00000000-0000-4000-8000-{:012X}", st.next);
    st.simulators.push(SimulatorView {
        udid: udid.clone(),
        name: name.into(),
        state: if booted { "Booted" } else { "Shutdown" }.into(),
        is_available: true,
        runtime_identifier: RUNTIME.into(),
        device_type_identifier: Some(DEVICE_TYPE.into()),
        device_set: None,
        light: None,
        disabled_count: None,
        from_pool,
        leased_by: None,
        memory_mb: None,
        processes: None,
    });
    udid
}

fn with_leases(st: &State) -> Vec<SimulatorView> {
    st.simulators
        .iter()
        .map(|s| {
            let mut s = s.clone();
            s.leased_by = st.leases.iter().find(|l| l.lease.udid == s.udid).map(|l| l.lease.owner.clone());
            s
        })
        .collect()
}

fn find<'a>(st: &'a mut State, udid: &str) -> Result<&'a mut SimulatorView> {
    st.simulators
        .iter_mut()
        .find(|s| s.udid.eq_ignore_ascii_case(udid) || s.name == udid)
        .ok_or_else(|| FiosError::simulator(format!("No simulator {udid}.")))
}

fn output(v: serde_json::Value) -> Output {
    let mut v = v;
    if let Some(o) = v.as_object_mut() {
        o.insert("schemaVersion".into(), json!(1));
    }
    Output(v)
}

fn me() -> ProcessRef {
    ProcessRef { pid: std::process::id() as i32, start_time: 0.0, name: "fiosd".into() }
}

/// Undoes a lease claim unless the request finished.
struct Claim<'a> {
    engine: &'a MemoryEngine,
    udid: String,
    armed: bool,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.armed {
            tracing::debug!(udid = %self.udid, "lease cancelled while preparing");
            self.engine.state().leases.retain(|l| l.lease.udid != self.udid);
        }
    }
}

/// Marks a simulator as being healed while the heal task lives.
struct Healing<'a> {
    engine: &'a MemoryEngine,
    udid: String,
}

impl Drop for Healing<'_> {
    fn drop(&mut self) {
        self.engine.state().healing.remove(&self.udid);
    }
}

impl Engine for MemoryEngine {
    async fn startup(&self, _cx: &Cx) -> Result<()> {
        self.state().started = true;
        Ok(())
    }

    async fn shutdown(&self, _cx: &Cx) {
        self.state().stopped = true;
    }

    async fn connection_closed(&self, _cx: &Cx, connection: &ConnectionInfo) -> Vec<EndedLease> {
        let mut st = self.state();
        let (gone, keep): (Vec<LeaseView>, Vec<LeaseView>) = std::mem::take(&mut st.leases)
            .into_iter()
            .partition(|l| matches!(l.bound_to, BoundTo::Connection { connection: c, .. } if c == connection.id));
        st.leases = keep;
        gone.into_iter()
            .map(|l| EndedLease { udid: l.lease.udid, owner: l.lease.owner, reason: LeaseEndReason::ConnectionClosed })
            .collect()
    }

    async fn status(&self, _cx: &Cx, _p: StatusParams) -> Result<Output> {
        let st = self.state();
        Ok(output(json!({ "simulators": with_leases(&st), "pool": st.pool })))
    }

    async fn leases(&self, _cx: &Cx, p: DeviceSetParams) -> Result<LeaseList> {
        let st = self.state();
        Ok(LeaseList {
            device_set: p.device_set,
            leases: st.leases.clone(),
            pool: Vec::new(),
            queue: Vec::new(),
            memory: None,
            output: Some(output(json!({ "leases": st.leases.iter().map(|l| &l.lease).collect::<Vec<_>>() }))),
        })
    }

    async fn lease_acquire(&self, cx: &Cx, p: LeaseAcquireParams) -> Result<LeaseGrant> {
        let owner = p
            .owner
            .clone()
            .or_else(|| cx.connection().and_then(|c| c.client.label.clone()))
            .or_else(|| cx.connection().map(|c| c.client.name.clone()))
            .unwrap_or_else(|| "unknown".into());
        let (bound_to, owner_process) = match &p.bind {
            LeaseBind::Connection => {
                let c = cx.connection().ok_or_else(|| {
                    FiosError::invalid("A lease bound to a connection needs a connection; background work has none.")
                })?;
                (
                    BoundTo::Connection { connection: c.id, client: c.client.kind, process: c.client.process.clone() },
                    None,
                )
            }
            LeaseBind::Process { pid, start_time } => {
                let process = ProcessRef { pid: *pid, start_time: start_time.unwrap_or(0.0), name: String::new() };
                (BoundTo::Process { process: process.clone() }, Some(process))
            }
            LeaseBind::Ttl => (BoundTo::Ttl, None),
        };
        let now = fios_host::clock::now();
        let ttl = p.ttl_seconds.unwrap_or(1800);
        let (udid, name) = {
            let mut st = self.state();
            let leased: BTreeSet<String> = st.leases.iter().map(|l| l.lease.udid.clone()).collect();
            let udid = match st.simulators.iter().find(|s| !leased.contains(&s.udid)) {
                Some(s) => s.udid.clone(),
                None => {
                    let n = st.next + 1;
                    add(&mut st, &format!("fast-ios {n}"), false, true)
                }
            };
            let name = find(&mut st, &udid)?.name.clone();
            let lease = Lease {
                udid: udid.clone(),
                owner: owner.clone(),
                owner_process,
                preparer: me(),
                device_set: p.device_set.clone().unwrap_or_else(|| "default".into()),
                leased_at: now,
                expires_at: now + chrono::Duration::seconds(ttl as i64),
                profile_name: if p.full { "full" } else { "general" }.into(),
                status: LeaseStatus::Preparing,
            };
            st.leases.push(LeaseView { lease, bound_to: bound_to.clone(), remaining_seconds: ttl as i64, name: None });
            (udid, name)
        };
        let mut claim = Claim { engine: self, udid: udid.clone(), armed: true };
        cx.say(format!("Booting {name}…"));
        if !self.boot_delay.is_zero() {
            tokio::time::sleep(self.boot_delay).await;
        }
        let lease = {
            let mut st = self.state();
            let sim = find(&mut st, &udid)?;
            sim.state = "Booted".into();
            sim.light = Some(!p.full);
            let l = st.leases.iter_mut().find(|l| l.lease.udid == udid).ok_or(FiosError::Cancelled)?;
            l.lease.status = LeaseStatus::Ready;
            l.name = Some(name.clone());
            l.lease.clone()
        };
        claim.armed = false;
        cx.emit(Event::LeaseAcquired {
            udid: udid.clone(),
            owner: owner.clone(),
            bound_to: bound_to.clone(),
            expires_at: lease.expires_at,
        });
        cx.request_refresh();
        Ok(LeaseGrant {
            status: GrantStatus::Leased,
            output: output(
                json!({ "udid": udid, "name": name, "owner": owner, "expiresAt": fios_core::json::date::format(&lease.expires_at) }),
            ),
            lease: Some(lease),
            bound_to: Some(bound_to),
        })
    }

    async fn lease_release(&self, cx: &Cx, p: LeaseReleaseParams) -> Result<LeaseReleaseOutcome> {
        let ended = {
            let mut st = self.state();
            let i = st.leases.iter().position(|l| l.lease.udid.eq_ignore_ascii_case(&p.udid));
            let ended = i.map(|i| st.leases.remove(i));
            if p.shutdown && ended.is_some() {
                cx.expect_shutdown(&p.udid);
                find(&mut st, &p.udid)?.state = "Shutdown".into();
            }
            ended
        };
        if let Some(l) = &ended {
            cx.emit(Event::LeaseReleased {
                udid: l.lease.udid.clone(),
                owner: l.lease.owner.clone(),
                reason: LeaseEndReason::Released,
            });
        }
        Ok(LeaseReleaseOutcome {
            udid: p.udid.clone(),
            released: ended.is_some(),
            output: output(json!({ "udid": p.udid, "released": ended.is_some() })),
        })
    }

    async fn lease_renew(&self, cx: &Cx, p: LeaseRenewParams) -> Result<LeaseRenewOutcome> {
        let now = fios_host::clock::now();
        let expires_at = {
            let mut st = self.state();
            let l = st
                .leases
                .iter_mut()
                .find(|l| l.lease.udid.eq_ignore_ascii_case(&p.udid))
                .ok_or_else(|| FiosError::invalid(format!("{} is not leased.", p.udid)))?;
            let ttl = p.ttl_seconds.unwrap_or(1800);
            l.lease.expires_at = now + chrono::Duration::seconds(ttl as i64);
            l.remaining_seconds = ttl as i64;
            l.lease.expires_at
        };
        cx.emit(Event::LeaseRenewed { udid: p.udid.clone(), expires_at });
        Ok(LeaseRenewOutcome { udid: p.udid, expires_at })
    }

    async fn pool_get(&self, _cx: &Cx, _p: DeviceSetParams) -> Result<PoolReport> {
        let st = self.state();
        Ok(PoolReport {
            config: st.pool.clone(),
            free: free(&st),
            booted: Vec::new(),
            short_because: None,
            output: None,
        })
    }

    async fn pool_set(&self, cx: &Cx, p: PoolSetParams) -> Result<PoolReport> {
        let (config, free) = {
            let mut st = self.state();
            if let Some(size) = p.size {
                st.pool.size = size;
            }
            if p.idle_minutes.is_some() {
                st.pool.idle_minutes = p.idle_minutes;
            }
            (st.pool.clone(), free(&st))
        };
        cx.emit(Event::PoolChanged { config: config.clone(), free: free.clone() });
        Ok(PoolReport {
            output: Some(output(json!({ "pool": config }))),
            config,
            free,
            booted: Vec::new(),
            short_because: None,
        })
    }

    async fn slim(&self, cx: &Cx, p: SlimParams) -> Result<Output> {
        let (udid, live) = {
            let mut st = self.state();
            let s = find(&mut st, &p.simulator)?;
            s.light = Some(true);
            s.disabled_count = Some(30);
            (s.udid.clone(), s.state == "Booted")
        };
        cx.emit(Event::SimulatorSlimmed {
            udid: udid.clone(),
            profile: "general".into(),
            disabled: 30,
            live,
            reason: SlimReason::Requested,
        });
        Ok(output(json!({ "udid": udid, "light": true })))
    }

    async fn off(&self, cx: &Cx, p: OffParams) -> Result<Output> {
        let (udid, running) = {
            let mut st = self.state();
            let s = find(&mut st, &p.simulator)?;
            s.light = Some(false);
            s.disabled_count = Some(0);
            (s.udid.clone(), s.state == "Booted")
        };
        cx.emit(Event::SimulatorMadeFull { udid: udid.clone(), running });
        Ok(output(json!({ "udid": udid, "light": false })))
    }

    async fn shutdown_simulator(&self, cx: &Cx, p: ShutdownParams) -> Result<Output> {
        let udid = {
            let mut st = self.state();
            let s = find(&mut st, &p.simulator)?;
            cx.expect_shutdown(&s.udid);
            s.state = "Shutdown".into();
            s.udid.clone()
        };
        Ok(output(json!({ "udid": udid, "state": "Shutdown" })))
    }

    async fn boot(&self, _cx: &Cx, p: BootParams) -> Result<Output> {
        let udid = {
            let mut st = self.state();
            let s = find(&mut st, &p.simulator)?;
            s.state = "Booted".into();
            s.udid.clone()
        };
        Ok(output(json!({ "udid": udid, "state": "Booted" })))
    }

    async fn run(&self, cx: &Cx, p: RunParams) -> Result<Output> {
        cx.say("Building…");
        Ok(output(json!({ "app": p.app, "simulator": p.simulator, "launched": !p.no_launch })))
    }

    async fn shot(&self, _cx: &Cx, p: ShotParams) -> Result<Output> {
        Ok(output(json!({ "udid": p.udid, "image": p.out.unwrap_or_else(|| "/tmp/fast-ios-shot.png".into()) })))
    }

    async fn heal(&self, cx: &Cx, p: HealParams) -> Result<Output> {
        let udid = find(&mut self.state(), &p.simulator)?.udid.clone();
        let mut seconds = 0u64;
        loop {
            if p.seconds.is_some_and(|limit| seconds >= limit) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            seconds += 1;
            cx.progress(Progress::data(json!({ "event": "watching", "udid": udid, "seconds": seconds })));
        }
        Ok(output(json!({ "udid": udid, "seconds": seconds, "repairs": 0 })))
    }

    async fn repairs(&self, _cx: &Cx, p: RepairsParams) -> Result<Output> {
        let st = self.state();
        let limit = p.limit.unwrap_or(u32::MAX) as usize;
        Ok(output(json!({ "repairs": st.repairs.iter().rev().take(limit).collect::<Vec<_>>() })))
    }

    async fn savings(&self, _cx: &Cx, _p: SavingsParams) -> Result<Output> {
        let st = self.state();
        let light = st.simulators.iter().filter(|s| s.light == Some(true)).count();
        Ok(output(json!({ "lightSimulators": light, "savedMB": light * 600 })))
    }

    async fn measure(&self, _cx: &Cx, p: MeasureParams) -> Result<Output> {
        Ok(output(json!({ "simulator": p.simulator, "memoryMB": 512 })))
    }

    async fn scan(&self, _cx: &Cx) -> Result<WorldScan> {
        let st = self.state();
        Ok(WorldScan { simulators: with_leases(&st), leases: st.leases.clone(), pool: Vec::new(), memory: None })
    }

    async fn new_device(&self, cx: &Cx, device: NewDevice) -> Result<()> {
        self.state().new_devices.push(device.clone());
        if device.is_shutdown {
            cx.emit(Event::SimulatorSlimmed {
                udid: device.udid,
                profile: "general".into(),
                disabled: 30,
                live: false,
                reason: SlimReason::NewDevice,
            });
        }
        Ok(())
    }

    async fn reap_leases(&self, _cx: &Cx) -> Result<Vec<EndedLease>> {
        let now = fios_host::clock::now();
        let mut st = self.state();
        let (gone, keep): (Vec<LeaseView>, Vec<LeaseView>) =
            std::mem::take(&mut st.leases).into_iter().partition(|l| l.lease.expires_at <= now);
        st.leases = keep;
        Ok(gone
            .into_iter()
            .map(|l| EndedLease { udid: l.lease.udid, owner: l.lease.owner, reason: LeaseEndReason::Expired })
            .collect())
    }

    async fn sample_memory(&self, _cx: &Cx) -> Result<Option<MemoryReading>> {
        let st = self.state();
        Ok(Some(MemoryReading {
            memory: MemoryStatus { available_mb: 8192, total_mb: 32768, pressure: "normal".into() },
            simulators: st
                .simulators
                .iter()
                .filter(|s| s.state == "Booted")
                .map(|s| SimulatorMemory { udid: s.udid.clone(), processes: 60, bytes: 512 * 1024 * 1024 })
                .collect(),
        }))
    }

    fn wants_heal(&self, simulator: &SimulatorView) -> bool {
        simulator.is_booted() && simulator.light == Some(true)
    }

    async fn heal_simulator(&self, cx: &Cx, simulator: SimulatorView) -> Result<()> {
        self.state().healing.insert(simulator.udid.clone());
        let _guard = Healing { engine: self, udid: simulator.udid.clone() };
        let repair = json!({ "udid": simulator.udid, "outcome": "ignored" });
        self.state().repairs.push(repair);
        cx.emit(Event::Repair {
            udid: simulator.udid.clone(),
            bundle_identifier: "com.example.app".into(),
            outcome: RepairOutcome::Ignored,
            label: None,
            mach_service: None,
            process: None,
            why: Some("watching".into()),
            repair_ms: None,
        });
        std::future::pending::<()>().await;
        Ok(())
    }
}

fn free(st: &State) -> Vec<String> {
    st.simulators
        .iter()
        .filter(|s| s.from_pool && s.state == "Booted" && !st.leases.iter().any(|l| l.lease.udid == s.udid))
        .map(|s| s.udid.clone())
        .collect()
}
