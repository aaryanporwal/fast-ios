//! The single source for "how big is this simulator when full" and "how much
//! does light save". The CLI and the menu bar app both use it.
//!
//! After `fast-ios off`, a running simulator gets its services enabled again,
//! so its disabled.plist and its live launchd both say "nothing is off". But
//! enable does not start those services: the simulator keeps running light
//! until its next start. A measurement counts as full only when the
//! simulator started after it was made full.
//!
//! Everything here is pure; reading devices, memory and stock-baselines.json
//! is `fios_sim::savings`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::catalog;
use crate::json::date::{self, Date};
use crate::model::{FastIosState, SimDevice, SimMeasurement};

/// Memory keeps climbing for about 3 minutes after a start; fast-ios's own
/// measurements are taken then.
pub const SETTLE_SECONDS: f64 = 180.0;

/// A full iPhone 18 Pro on iOS 27.0, 3 minutes after boot, measured with the
/// footprint tool on 15 Nov 2026. Used when this Mac has no measurement of
/// its own.
pub const ESTIMATED_FULL_BYTES: i64 = 2_845 * 1_048_576;
pub const ESTIMATE_DESCRIPTION: &str = "a full iPhone 18 Pro on iOS 27.0 (2,845 MB), measured on another Mac";

/// What fast-ios knows about one simulator at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub udid: String,
    pub runtime: String,
    pub device_type: Option<String>,
    pub is_booted: bool,
    /// Labels disabled in the simulator's disabled.plist.
    pub disk_disabled: BTreeSet<String>,
    /// Labels its running launchd reports disabled; None when not read.
    pub live_disabled: Option<BTreeSet<String>>,
    pub measurement: Option<SimMeasurement>,
    /// Seconds since its launchd_sim started.
    pub boot_age: Option<f64>,
    /// When fast-ios turned its services back on while it ran (`off`).
    pub full_after_restart_since: Option<Date>,
}

impl Observation {
    /// An observation of `device`; `state` supplies `fullAfterRestart`.
    pub fn new(
        device: &SimDevice,
        disk_disabled: BTreeSet<String>,
        live_disabled: Option<BTreeSet<String>>,
        measurement: Option<SimMeasurement>,
        boot_age: Option<f64>,
        state: &FastIosState,
    ) -> Self {
        Self {
            udid: device.udid.clone(),
            runtime: device.runtime_identifier.clone(),
            device_type: device.device_type_identifier.clone(),
            is_booted: device.is_booted(),
            disk_disabled,
            live_disabled,
            measurement,
            boot_age,
            full_after_restart_since: state.full_after_restart.as_ref().and_then(|m| m.get(&device.udid).copied()),
        }
    }

    /// Started before `off` turned its services back on: still light in
    /// memory, whatever the files say.
    pub fn started_before_made_full(&self, now: Date) -> bool {
        let (true, Some(since)) = (self.is_booted, self.full_after_restart_since) else { return false };
        // Unknown start: assume the worst.
        let Some(age) = self.boot_age else { return true };
        now - chrono::Duration::milliseconds((age * 1000.0) as i64) < since
    }

    /// Running with services off right now (or still light until restart).
    pub fn is_running_light(&self, now: Date) -> bool {
        let off = if self.is_booted { self.live_disabled.as_ref() } else { None }.unwrap_or(&self.disk_disabled);
        let slimmable = catalog::slimmable();
        off.iter().any(|l| slimmable.contains(l)) || self.started_before_made_full(now)
    }

    pub fn is_settling(&self) -> bool {
        self.is_booted && self.boot_age.unwrap_or(f64::INFINITY) < SETTLE_SECONDS
    }
}

/// True only when this measurement is a real full size: running, settled,
/// nothing fast-ios manages is off on disk or in launchd, and it started
/// after it was last made full.
pub fn is_really_full(o: &Observation, now: Date) -> bool {
    let (true, Some(_), Some(age)) = (o.is_booted, o.measurement, o.boot_age) else { return false };
    if age < SETTLE_SECONDS {
        return false;
    }
    if o.disk_disabled.iter().any(|l| catalog::is_managed(l)) {
        return false;
    }
    if let Some(live) = &o.live_disabled
        && live.iter().any(|l| catalog::is_slimmable(l))
    {
        return false;
    }
    !o.started_before_made_full(now)
}

/// Where a full-size figure came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineSource {
    /// Measured on this same simulator while it was really full.
    Measured(Date),
    /// Measured on another simulator of the same model and iOS version.
    SameModel(Date),
    /// No measurement on this Mac: the published reference figure.
    Estimated,
}

/// A simulator's full size, and where that figure came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullBaseline {
    pub bytes: i64,
    pub source: BaselineSource,
}

impl FullBaseline {
    pub fn is_measured(&self) -> bool {
        !matches!(self.source, BaselineSource::Estimated)
    }

    /// "measured", "measured on the same model" or "estimated".
    pub fn label(&self) -> &'static str {
        match self.source {
            BaselineSource::Measured(_) => "measured",
            BaselineSource::SameModel(_) => "measured on the same model",
            BaselineSource::Estimated => "estimated",
        }
    }
}

/// One simulator's saving: its full size minus what it uses now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saving {
    pub current: i64,
    pub baseline: FullBaseline,
    /// Memory is still climbing: the saving will shrink a little.
    pub settling: bool,
}

impl Saving {
    pub fn saved(&self) -> i64 {
        (self.baseline.bytes - self.current).max(0)
    }
}

/// The saving of a running light simulator; None for anything else, and
/// None when its full size is not known on this Mac: the estimate comes
/// from another Mac and another iOS version, so a light simulator already
/// using more than it shows the estimate is wrong here, and full minus now
/// would read as nothing saved.
pub fn saving_for(o: &Observation, store: &BaselineStore, now: Date) -> Option<Saving> {
    if !o.is_booted || !o.is_running_light(now) {
        return None;
    }
    let m = o.measurement?;
    let baseline = store.baseline(&o.udid, &o.runtime, o.device_type.as_deref());
    if !baseline.is_measured() && m.bytes >= baseline.bytes {
        return None;
    }
    Some(Saving { current: m.bytes, baseline, settling: o.is_settling() })
}

/// Savings added up; the total's source is the weakest one in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Total {
    pub saved: i64,
    pub current: i64,
    pub full: i64,
    pub count: usize,
    pub settling: bool,
    pub source: BaselineSource,
}

pub fn total(savings: &[Saving]) -> Option<Total> {
    if savings.is_empty() {
        return None;
    }
    let mut t = Total { saved: 0, current: 0, full: 0, count: 0, settling: false, source: BaselineSource::Estimated };
    let mut rank = 0;
    let mut newest: Option<Date> = None;
    for s in savings {
        t.saved += s.saved();
        t.current += s.current;
        t.full += s.baseline.bytes;
        t.count += 1;
        t.settling = t.settling || s.settling;
        match s.baseline.source {
            BaselineSource::Measured(d) => newest = newest.max(Some(d)),
            BaselineSource::SameModel(d) => {
                rank = rank.max(1);
                newest = newest.max(Some(d));
            }
            BaselineSource::Estimated => rank = 2,
        }
    }
    let newest = newest.unwrap_or(chrono::DateTime::<chrono::Utc>::MIN_UTC);
    t.source = match rank {
        2 => BaselineSource::Estimated,
        1 => BaselineSource::SameModel(newest),
        _ => BaselineSource::Measured(newest),
    };
    Some(t)
}

/// Lanes running in one simulator, measured now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneHost {
    pub udid: String,
    /// Lanes running in it.
    pub lanes: usize,
    /// Their apps' phys_footprint, summed.
    pub lane_bytes: i64,
    /// The whole simulator now, its lanes included; None when not measured.
    pub simulator_bytes: Option<i64>,
}

impl LaneHost {
    /// Without lanes every copy would need a simulator of its own: all but
    /// the first lane spare one each.
    pub fn simulators_avoided(&self) -> usize {
        self.lanes.saturating_sub(1)
    }

    /// The shared simulator without its lanes: what each simulator not
    /// booted would use, at the size this one uses now.
    pub fn base_bytes(&self) -> Option<i64> {
        self.simulator_bytes.map(|b| (b - self.lane_bytes).max(0))
    }

    pub fn saved(&self) -> i64 {
        self.base_bytes().unwrap_or(0) * self.simulators_avoided() as i64
    }
}

/// Everything fast-ios saves right now, and what the simulators use: one
/// figure for the CLI, the MCP tools and the menu bar app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Every running simulator now, lanes included.
    pub using: i64,
    /// Running simulators.
    pub running: usize,
    /// Running simulators whose memory was read; `using` adds up only these.
    pub measured: usize,
    /// Running light simulators against full ones.
    pub light: Option<Total>,
    /// Lanes running.
    pub lanes: usize,
    /// Simulators the lanes spare.
    pub simulators_avoided: usize,
    /// What those simulators would use.
    pub lane_saved: i64,
}

impl Summary {
    pub fn light_saved(&self) -> i64 {
        self.light.map_or(0, |t| t.saved)
    }

    pub fn saved(&self) -> i64 {
        self.light_saved() + self.lane_saved
    }

    /// What the same work would use without fast-ios.
    pub fn without_fast_ios(&self) -> i64 {
        self.using + self.saved()
    }

    pub fn settling(&self) -> bool {
        self.light.is_some_and(|t| t.settling)
    }

    /// "measured", "measured on the same model" or "estimated": how the
    /// light part's full size is known. Lanes are always measured.
    pub fn basis(&self) -> &'static str {
        match self.light.filter(|t| t.saved > 0).map(|t| t.source) {
            Some(BaselineSource::Estimated) => "estimated",
            Some(BaselineSource::SameModel(_)) => "measured on the same model",
            _ => "measured",
        }
    }

    /// One sentence: what the simulators use now and what fast-ios saves.
    pub fn sentence(&self) -> String {
        if self.running == 0 {
            return "No simulators running, so nothing to save right now.".into();
        }
        if self.measured == 0 {
            return match self.running {
                1 => "1 simulator running; its memory is not measured yet.".into(),
                n => format!("{n} simulators running; their memory is not measured yet."),
            };
        }
        let using = format!("Simulators use {} now", gb(self.using));
        if self.saved() <= 0 {
            return format!("{using}.");
        }
        let mut parts = Vec::new();
        if let Some(t) = self.light.filter(|t| t.saved > 0) {
            parts.push(format!(
                "{} by {} light simulator{}",
                gb(t.saved),
                t.count,
                if t.count == 1 { "" } else { "s" }
            ));
        }
        if self.lane_saved > 0 {
            parts.push(format!(
                "{} by {} lanes sharing a simulator instead of {} more",
                gb(self.lane_saved),
                self.lanes,
                self.simulators_avoided
            ));
        }
        let estimate = if self.basis() == "estimated" { ", estimated" } else { "" };
        format!(
            "{using}; fast-ios saves about {} ({}{estimate}). Without it: {}.",
            gb(self.saved()),
            parts.join(", "),
            gb(self.without_fast_ios())
        )
    }

    /// The `savings` object in JSON output and MCP results.
    pub fn report(&self) -> SummaryReport {
        SummaryReport {
            using_bytes: self.using,
            saved_bytes: self.saved(),
            without_fast_ios_bytes: self.without_fast_ios(),
            running: self.running,
            measured: self.measured,
            light: self.light.map(|t| LightReport {
                saved_bytes: t.saved,
                count: t.count,
                current_bytes: t.current,
                full_bytes: t.full,
                settling: t.settling,
            }),
            lanes: LanesReport {
                count: self.lanes,
                simulators_avoided: self.simulators_avoided,
                saved_bytes: self.lane_saved,
            },
            basis: self.basis().into(),
            estimate: (self.basis() == "estimated").then(|| ESTIMATE_DESCRIPTION.to_string()),
            settling: self.settling(),
            summary: self.sentence(),
        }
    }
}

/// "850 MB", "2.1 GB".
pub fn gb(bytes: i64) -> String {
    crate::memory_advice::format_mb(bytes.max(0) / 1_048_576)
}

/// Adds up what the running simulators use (`running_bytes`, one entry
/// each, None when not measured), the light saving, and what the lanes in
/// `hosts` spare.
pub fn summarize(running_bytes: &[Option<i64>], light: Option<Total>, hosts: &[LaneHost]) -> Summary {
    Summary {
        using: running_bytes.iter().flatten().sum(),
        running: running_bytes.len(),
        measured: running_bytes.iter().flatten().count(),
        light,
        lanes: hosts.iter().map(|h| h.lanes).sum(),
        simulators_avoided: hosts.iter().map(LaneHost::simulators_avoided).sum(),
        lane_saved: hosts.iter().map(LaneHost::saved).sum(),
    }
}

/// [`Summary`] as JSON: the `savings` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryReport {
    /// Every running simulator now, lanes included.
    pub using_bytes: i64,
    /// Light simulators plus lanes.
    pub saved_bytes: i64,
    /// usingBytes + savedBytes.
    pub without_fast_ios_bytes: i64,
    pub running: usize,
    /// Running simulators whose memory was read.
    pub measured: usize,
    pub light: Option<LightReport>,
    pub lanes: LanesReport,
    pub basis: String,
    pub estimate: Option<String>,
    pub settling: bool,
    /// The same figures in one sentence.
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LightReport {
    pub saved_bytes: i64,
    pub count: usize,
    pub current_bytes: i64,
    pub full_bytes: i64,
    pub settling: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanesReport {
    pub count: usize,
    pub simulators_avoided: usize,
    pub saved_bytes: i64,
}

/// One measured full size in stock-baselines.json.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineEntry {
    pub bytes: i64,
    pub processes: usize,
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    #[serde(with = "date::iso")]
    pub measured_at: Date,
}

/// Full sizes measured on this Mac (stock-baselines.json beside state.json).
/// Version 2 entries passed [`is_really_full`]; files without a version were
/// written by the menu bar app under an old rule that could record a
/// still-light simulator, so [`BaselineStore::from_json`] drops them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineStore {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    #[serde(default)]
    pub entries: BTreeMap<String, BaselineEntry>,
}

impl Default for BaselineStore {
    fn default() -> Self {
        Self { version: Some(Self::CURRENT_VERSION), entries: BTreeMap::new() }
    }
}

impl BaselineStore {
    pub const CURRENT_VERSION: i64 = 2;

    /// Parses the file; an unreadable or older file is an empty store.
    pub fn from_json(bytes: &[u8]) -> Self {
        match serde_json::from_slice::<Self>(bytes) {
            Ok(s) if s.version.unwrap_or(0) >= Self::CURRENT_VERSION => s,
            _ => Self::default(),
        }
    }

    /// Records each observation that is really full. One sample per minute
    /// per simulator. Returns true when something changed.
    pub fn record(&mut self, observations: &[Observation], now: Date) -> bool {
        let mut changed = false;
        for o in observations.iter().filter(|o| is_really_full(o, now)) {
            let Some(m) = o.measurement else { continue };
            if let Some(old) = self.entries.get(&o.udid)
                && (now - old.measured_at) < chrono::Duration::seconds(60)
            {
                continue;
            }
            self.entries.insert(
                o.udid.clone(),
                BaselineEntry {
                    bytes: m.bytes,
                    processes: m.processes,
                    runtime: o.runtime.clone(),
                    device_type: o.device_type.clone(),
                    measured_at: now,
                },
            );
            changed = true;
        }
        self.version = Some(Self::CURRENT_VERSION);
        changed
    }

    pub fn baseline_for(&self, device: &SimDevice) -> FullBaseline {
        self.baseline(&device.udid, &device.runtime_identifier, device.device_type_identifier.as_deref())
    }

    /// The full size to compare with: this simulator's own measurement, else
    /// the newest of the same model and runtime, else the estimate.
    pub fn baseline(&self, udid: &str, runtime: &str, device_type: Option<&str>) -> FullBaseline {
        if let Some(own) = self.entries.get(udid) {
            return FullBaseline { bytes: own.bytes, source: BaselineSource::Measured(own.measured_at) };
        }
        let peer = self
            .entries
            .values()
            .filter(|e| e.runtime == runtime && e.device_type.as_deref() == device_type)
            .max_by_key(|e| e.measured_at);
        match peer {
            Some(p) => FullBaseline { bytes: p.bytes, source: BaselineSource::SameModel(p.measured_at) },
            None => FullBaseline { bytes: ESTIMATED_FULL_BYTES, source: BaselineSource::Estimated },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Date {
        date::parse("2026-12-03T12:00:00Z").unwrap()
    }

    fn obs(booted: bool, age: Option<f64>) -> Observation {
        Observation {
            udid: "U".into(),
            runtime: "rt".into(),
            device_type: Some("dt".into()),
            is_booted: booted,
            disk_disabled: BTreeSet::new(),
            live_disabled: Some(BTreeSet::new()),
            measurement: Some(SimMeasurement { processes: 200, bytes: 3_000_000_000 }),
            boot_age: age,
            full_after_restart_since: None,
        }
    }

    #[test]
    fn still_light_after_off_until_restart() {
        let mut o = obs(true, Some(600.0));
        o.full_after_restart_since = Some(now() - chrono::Duration::seconds(60));
        assert!(o.started_before_made_full(now()));
        assert!(o.is_running_light(now()));
        assert!(!is_really_full(&o, now()));
        o.boot_age = Some(30.0);
        assert!(!o.started_before_made_full(now()));
        o.boot_age = None;
        assert!(o.started_before_made_full(now()), "unknown start: assume the worst");
    }

    #[test]
    fn really_full_needs_settled_and_nothing_off() {
        assert!(is_really_full(&obs(true, Some(200.0)), now()));
        assert!(!is_really_full(&obs(true, Some(100.0)), now()));
        let mut o = obs(true, Some(200.0));
        o.disk_disabled.insert("com.apple.assetsd".into());
        assert!(!is_really_full(&o, now()));
    }

    #[test]
    fn baselines_and_record() {
        let mut store = BaselineStore::default();
        assert_eq!(store.baseline("U", "rt", Some("dt")).source, BaselineSource::Estimated);
        assert!(store.record(&[obs(true, Some(200.0))], now()));
        assert!(!store.record(&[obs(true, Some(200.0))], now() + chrono::Duration::seconds(30)), "one sample a minute");
        let b = store.baseline("U", "rt", Some("dt"));
        assert_eq!(b.label(), "measured");
        let peer = store.baseline("OTHER", "rt", Some("dt"));
        assert_eq!(peer.label(), "measured on the same model");
        let json = crate::json::to_string(&store).unwrap();
        assert_eq!(BaselineStore::from_json(json.as_bytes()), store);
        assert_eq!(
            BaselineStore::from_json(br#"{"entries":{}}"#),
            BaselineStore::default(),
            "unversioned file dropped"
        );
    }

    #[test]
    fn totals_take_the_weakest_source() {
        let mut light = obs(true, Some(400.0));
        light.live_disabled = Some(["com.apple.assetsd".to_string()].into());
        light.measurement = Some(SimMeasurement { processes: 80, bytes: 1_000_000_000 });
        let s = saving_for(&light, &BaselineStore::default(), now()).unwrap();
        assert_eq!(s.saved(), ESTIMATED_FULL_BYTES - 1_000_000_000);
        let t = total(&[s, s]).unwrap();
        assert_eq!(t.count, 2);
        assert_eq!(t.source, BaselineSource::Estimated);
        assert!(total(&[]).is_none());
        assert!(saving_for(&obs(true, Some(400.0)), &BaselineStore::default(), now()).is_none(), "full is no saving");
    }

    #[test]
    fn an_estimate_below_what_light_uses_is_no_saving() {
        let mut light = obs(true, Some(400.0));
        light.live_disabled = Some(["com.apple.assetsd".to_string()].into());
        light.measurement = Some(SimMeasurement { processes: 76, bytes: 8_638 * 1_048_576 });
        assert!(saving_for(&light, &BaselineStore::default(), now()).is_none(), "not 0 MB saved: unknown");
        // A real measurement on this Mac still counts, even when light is no smaller.
        let mut store = BaselineStore::default();
        store.entries.insert(
            "U".into(),
            BaselineEntry {
                bytes: 8_000 * 1_048_576,
                processes: 200,
                runtime: "rt".into(),
                device_type: Some("dt".into()),
                measured_at: now(),
            },
        );
        assert_eq!(saving_for(&light, &store, now()).unwrap().saved(), 0);
    }

    #[test]
    fn lanes_spare_all_but_one_simulator() {
        let mb = 1_048_576;
        let host = LaneHost { udid: "U".into(), lanes: 4, lane_bytes: 120 * mb, simulator_bytes: Some(3_070 * mb) };
        assert_eq!(host.simulators_avoided(), 3);
        assert_eq!(host.saved(), 3 * 2_950 * mb);
        let one = LaneHost { lanes: 1, ..host.clone() };
        assert_eq!(one.saved(), 0, "one lane is one simulator");
        let unmeasured = LaneHost { simulator_bytes: None, ..host.clone() };
        assert_eq!(unmeasured.saved(), 0);

        let s = summarize(&[Some(3_070 * mb), Some(9_000 * mb)], None, std::slice::from_ref(&host));
        assert_eq!(s.using, 12_070 * mb);
        assert_eq!(s.saved(), 3 * 2_950 * mb);
        assert_eq!(s.without_fast_ios(), s.using + s.saved());
        assert_eq!(s.basis(), "measured");
        assert_eq!(
            s.sentence(),
            "Simulators use 11.8 GB now; fast-ios saves about 8.6 GB (8.6 GB by 4 lanes sharing a simulator instead of 3 more). Without it: 20.4 GB."
        );
        let r = s.report();
        assert_eq!(r.lanes.simulators_avoided, 3);
        assert_eq!(r.estimate, None);
        let v = crate::json::to_value(&r).unwrap();
        assert!(v.get("withoutFastIosBytes").is_some(), "{v}");
    }

    #[test]
    fn summary_sentences() {
        assert_eq!(Summary::default().sentence(), "No simulators running, so nothing to save right now.");
        let full = summarize(&[Some(9_919 * 1_048_576)], None, &[]);
        assert_eq!(full.sentence(), "Simulators use 9.7 GB now.");
        let t = Total {
            saved: 2_000 * 1_048_576,
            current: 845 * 1_048_576,
            full: 2_845 * 1_048_576,
            count: 1,
            settling: false,
            source: BaselineSource::Estimated,
        };
        let light = summarize(&[Some(845 * 1_048_576)], Some(t), &[]);
        assert_eq!(
            light.sentence(),
            "Simulators use 845 MB now; fast-ios saves about 2.0 GB (2.0 GB by 1 light simulator, estimated). Without it: 2.8 GB."
        );
        assert_eq!(light.report().estimate.as_deref(), Some(ESTIMATE_DESCRIPTION));
        assert_eq!(summarize(&[None], None, &[]).sentence(), "1 simulator running; its memory is not measured yet.");
        assert_eq!(
            summarize(&[None, None], None, &[]).sentence(),
            "2 simulators running; their memory is not measured yet."
        );
    }
}
